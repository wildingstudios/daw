use crate::{
    app::State,
    kit::{self, Gesture, NumberRange, chip, text_button},
    media::MediaDrag,
    theme::*,
};
use daw_core::{Edit, Project, Target, TrackId, fx::visual::*, note_name};
use daw_engine::LiveMidi;
use rune_ui::{Color, Cursor, Drag, DragPayload, El, PayloadHover, Phase, PopupMenu, Shape, TextEdit, Tx, canvas, col, el, row, text};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct At(TrackId, u32);

#[derive(Clone, Copy)]
struct GroupDrag(At, u32);

#[derive(Clone, Copy, Default)]
enum GroupChoice {
    #[default]
    First,
    Selected(u32),
    None,
}

#[derive(Clone, Copy, Default)]
struct Selection {
    group: GroupChoice,
    centre: Option<u8>,
    collapsed: bool,
    effect: Option<Scope>,
}

#[derive(Default)]
pub struct Ui {
    selection: HashMap<At, Selection>,
    learn: Option<(At, u32)>,
    rename: Option<(At, u32)>,
    name: TextEdit,
    grab: [f32; 2],
    drop_note: Option<(At, u8)>,
    pan: [f32; 2],
    audition: Option<(At, u8)>,
}

impl Ui {
    fn clear_group(&mut self, at: At) {
        let sel = self.selection.entry(at).or_default();
        sel.group = GroupChoice::None;
        if matches!(sel.effect, Some(Scope::Group(_) | Scope::Note(_))) {
            sel.effect = None;
        }
        if self.learn.is_some_and(|(owner, _)| owner == at) {
            self.learn = None;
        }
        if self.rename.is_some_and(|(owner, _)| owner == at) {
            self.rename = None;
        }
    }
    fn select(&mut self, at: At, id: u32) {
        let sel = self.selection.entry(at).or_default();
        sel.group = GroupChoice::Selected(id);
        if let Some(Scope::Group(_) | Scope::Note(_)) = sel.effect {
            sel.effect = Some(Scope::Group(id))
        }
        if self.learn != Some((at, id)) {
            self.learn = None
        }
    }
    fn inspect(&mut self, at: At, group: u32, effect: Option<Scope>, tx: &mut Tx) {
        self.select(at, group);
        let sel = self.selection.entry(at).or_default();
        sel.effect = effect;
        sel.collapsed = false;
        tx.scroll_into_view(format!("visual-group-{group}"));
        tx.scroll_to_instant("visual-inspector", 0., 0.);
    }
    pub fn learning(&self, p: &Project, m: LiveMidi) -> bool {
        self.learn.is_some_and(|(at, _)| {
            m.message[0] & 0xf0 == 0x90
                && m.message[2] > 0
                && (at.0.0 == m.track || m.track == 0 && p.track(at.0).is_some_and(|t| t.armed && t.input.hears_midi(m.port, m.message[0])))
        })
    }
}

#[cfg(debug_assertions)]
pub fn effects_scene(s: &mut State) {
    crate::demo::visual(s, true);
    let track = s.project.track(s.selected.unwrap()).unwrap();
    s.visual.selection.entry(At(track.id, track.fx[0].id)).or_default().effect = Some(Scope::Output);
}

pub fn learn(s: &mut State, pitch: u8) {
    if let Some((at, id)) = s.visual.learn.take() {
        at.change(s, "Learn visual note", Gesture::Step, |r| r.assign(pitch, Some(id)));
        s.visual.selection.entry(at).or_default().centre = Some(pitch);
    }
}

impl At {
    fn change(self, s: &mut State, label: &str, gesture: Gesture, edit: impl FnOnce(&mut Rack)) {
        let Some(t) = s.project.track(self.0) else { return };
        let mut fx = t.fx.clone();
        let Some(r) = daw_core::container::find_mut(&mut fx, self.1).and_then(|f| f.visual.as_deref_mut()) else { return };
        edit(r);
        s.gesture(label, Edit::SetFx { owner: Some(self.0), fx }, gesture);
    }
    fn group(self, s: &mut State, id: u32, label: &str, edit: impl FnOnce(&mut Group)) {
        self.change(s, label, Gesture::Step, |r| {
            if let Some(g) = r.groups.iter_mut().find(|g| g.id == id) {
                edit(g)
            }
        });
    }
    fn files(self, s: &mut State, id: u32, files: &[PathBuf]) {
        let valid = pictures(files);
        if valid.is_empty() {
            s.notice = Some("Choose images or video files".into());
            return;
        }
        s.visual.select(self, id);
        self.group(s, id, "Add visual media", |g| g.files.extend(valid));
    }
    fn new_group(self, s: &mut State, tx: &mut Tx, drop: Option<(u8, &[PathBuf])>) {
        let files = drop.map(|(_, paths)| pictures(paths)).unwrap_or_default();
        if drop.is_some() && files.is_empty() {
            return;
        }
        let mut id = 0;
        self.change(s, "Add visual group", Gesture::Step, |r| {
            let starter = drop.is_some_and(|(n, _)| r.groups.len() == 1 && r.groups[0].notes == [n] && *r == Rack::new(true));
            id = if starter { r.groups[0].id } else { r.add_group() };
            if let Some((n, _)) = drop {
                r.assign(n, Some(id));
                let g = r.groups.last_mut().unwrap();
                if let Some(name) = files[0].file_stem().and_then(|s| s.to_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    g.name = name.to_owned();
                }
                g.files = files;
            }
        });
        if id != 0 {
            s.visual.inspect(self, id, None, tx);
        }
    }
    fn audition(self, s: &mut State, pitch: u8, on: bool) {
        let message = if on { [0x90, pitch, 100] } else { [0x80, pitch, 0] };
        if let Some(e) = &s.engine {
            e.send_midi(self.0, message)
        } else {
            if on && s.visual.learn.is_some_and(|(at, _)| at == self) {
                learn(s, pitch)
            }
            s.video.midi(&s.project, LiveMidi { track: self.0.0, port: 0, wide_cents: 0, range: 0, message });
        }
    }
}

fn picture(p: &Path) -> bool {
    daw_media::is_image(p) || daw_media::is_video(p)
}
fn pictures(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter(|p| picture(p)).cloned().collect()
}
fn drop_area(body: El, at: At, id: u32) -> El {
    body.on_payload_drop_as(move |s: &mut State, m: &MediaDrag, _, _| at.files(s, id, &m.0))
        .on_drop_files(move |s: &mut State, paths, _| at.files(s, id, paths))
        .accepts_files(picture)
}
fn colour(i: usize) -> Color {
    [CYAN(), VIOLET(), TEAL(), AMBER(), ORANGE(), REC()][i % 6]
}
fn button(key: &str, label: &str, on: bool) -> El {
    text_button(key, label, on.then(CYAN)).px(8.).h(26.)
}
fn order_name(o: Order) -> &'static str {
    match o {
        Order::RoundRobin => "Round robin",
        Order::Shuffle => "Shuffle",
        Order::Random => "Random",
    }
}
const KEY_HEIGHT: f32 = 21.;
fn note_at(y: f32) -> u8 {
    127 - (y / KEY_HEIGHT).floor().clamp(0., 127.) as u8
}

fn note_drops(body: El, at: At) -> El {
    body.accepts_payload(move |_: &State, p: &DragPayload| {
        p.downcast_ref::<GroupDrag>().is_some_and(|d| d.0 == at) || p.downcast_ref::<MediaDrag>().is_some_and(|m| m.0.iter().any(|p| picture(p)))
    })
    .on_payload_hover(move |s: &mut State, h: &PayloadHover, _| {
        s.visual.drop_note = h.point().map(|p| (at, note_at(p.y)));
    })
    .on_payload_drop_as(move |s: &mut State, d: &GroupDrag, p, _| {
        let pitch = note_at(p.y);
        at.change(s, "Assign visual note", Gesture::Step, |r| r.assign(pitch, Some(d.1)));
    })
    .on_payload_drop_as(move |s: &mut State, m: &MediaDrag, p, tx| at.new_group(s, tx, Some((note_at(p.y), &m.0))))
    .accepts_files(picture)
    .on_drop_move(move |s: &mut State, p, _| s.visual.drop_note = Some((at, note_at(p.y))))
    .on_drop_hover(|s: &mut State, over, _| {
        if !over {
            s.visual.drop_note = None;
        }
    })
    .on_drop_files(move |s: &mut State, files, tx| {
        s.visual.drop_note = None;
        if let Some(p) = tx.drop_point() {
            at.new_group(s, tx, Some((note_at(p.y), files)));
        }
    })
}

fn fx_button(at: At, group: u32, scope: Scope, count: usize, tint: Color) -> El {
    let (key, title, label) = match scope {
        Scope::Note(n) => (format!("visual-note-effects-{n}"), format!("Video effects for {}", note_name(n)), "FX".to_owned()),
        _ => (format!("visual-group-effects-{group}"), "Group video effects".into(), if count == 0 { "+ FX".into() } else { format!("{count} FX") }),
    };
    text_button(&key, &label, (count > 0).then_some(tint))
        .px(4.)
        .h(17.)
        .radius(4.)
        .label(&title)
        .help(title)
        .on_press(move |s: &mut State, tx: &mut Tx| s.visual.inspect(at, group, Some(scope), tx))
}

fn keys(s: &State, at: At, r: &Rack, id: u32, [width, height]: [f32; 2], centre: u8) -> El {
    let area = height - 64.;
    let h = KEY_HEIGHT;
    let rows = || (0..128).map(|i| (i, 127 - i as u8));
    let shift = move |tx: &mut Tx, by: f32| {
        tx.read_scroll_offset("visual-keys", move |_: &mut State, pos, tx| {
            if let Some(pos) = pos {
                tx.scroll_to_y("visual-keys", pos.offset[1] + by * h);
            }
        })
    };
    let held = |n| s.visual.drop_note == Some((at, n)) || s.video.held(at.0, at.1, n) || s.visual.audition == Some((at, n));
    let keys = super::piano::piano_keys(rows, h, h * 128., held, None, &[], true)
        .key("visual-piano")
        .cursor(Cursor::Pointer)
        .help("Hold to audition. Drop a group, image or video to assign a note")
        .on_drag(move |s: &mut State, d: &mut Drag, _| {
            let new = (d.phase != Phase::Up).then(|| (at, note_at(d.y)));
            if new != s.visual.audition {
                if let Some((old, n)) = s.visual.audition.take() {
                    old.audition(s, n, false)
                }
                if let Some((_, n)) = new {
                    at.audition(s, n, true)
                }
                s.visual.audition = new;
            }
        });
    let mut note_fx = [0usize; 128];
    for e in &r.effects {
        if let Scope::Note(n @ 0..=127) = e.scope {
            note_fx[n as usize] += 1;
        }
    }
    let labels = col().children(rows().map(|(_, n)| {
        let assigned = r.groups.iter().enumerate().find(|(_, g)| g.notes.contains(&n));
        let selected = assigned.is_some_and(|(_, g)| g.id == id);
        let tint = assigned.map_or(SUBTLE(), |(index, _)| colour(index));
        let pitch = note_name(n);
        let name = assigned.map(|(_, g)| {
            let group = g.id;
            let title = format!("{pitch} · {}", g.name);
            row()
                .key(format!("visual-name-{n}"))
                .min_w(0.)
                .grow(1.)
                .h(h)
                .center_y()
                .cursor(Cursor::Pointer)
                .role("button")
                .label(&title)
                .help(title)
                .focusable(true)
                .press_on_return()
                .child(text(g.name.clone()).min_w(0.).truncate().font(SMALL).color(accent_text(tint)))
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.visual.select(at, group);
                    tx.scroll_into_view(format!("visual-group-{group}"));
                })
        });
        let action = if selected { format!("Unassign {pitch}") } else { format!("Assign {pitch} to the selected group") };
        let toggle = row().key(format!("visual-map-{n}")).size(24., h);
        let toggle = if id == 0 {
            toggle
        } else {
            toggle
                .center()
                .role("button")
                .focusable(true)
                .press_on_return()
                .label(&action)
                .help(action)
                .hover_fill(fg(0.15))
                .child(text(if selected { "−" } else { "+" }).font(BODY).color(DIM()))
                .on_press(move |s: &mut State| at.change(s, "Assign visual note", Gesture::Step, |r| r.assign(n, (!selected).then_some(id))))
        };
        row()
            .size(width - super::piano::KEYS_W - 10., h)
            .pl(5.)
            .center_y()
            .gap(5.)
            .fill(if held(n) {
                CYAN().alpha(0.3)
            } else if selected {
                tint.alpha(0.16)
            } else if assigned.is_some() {
                tint.alpha(0.07)
            } else {
                fg(0.025)
            })
            .hover_fill(fg(0.12))
            .child(el().size(4., 12.).radius(2.).fill(tint))
            .child(text(pitch).font(MONO).w(34.).color(TEXT_2()))
            .child(name.unwrap_or_else(|| el().grow(1.)))
            .children(assigned.map(|(_, g)| fx_button(at, g.id, Scope::Note(n), note_fx[n as usize], tint)))
            .child(toggle)
    }));
    col()
        .w(width)
        .gap(6.)
        .child(
            row()
                .gap(4.)
                .child(button("visual-down", "−12", false).grow(1.).on_press(move |_: &mut State, tx: &mut Tx| shift(tx, 12.)))
                .child(button("visual-up", "+12", false).grow(1.).on_press(move |_: &mut State, tx: &mut Tx| shift(tx, -12.))),
        )
        .child(kit::scroll_bar(
            col().key("visual-keys").size(width, area).min_h(area).scroll(rune_ui::ScrollSpec::default()).child(note_drops(
                row()
                    .key(format!("visual-key-stack-{}-{}-{centre}", at.0.0, at.1))
                    .h(128. * h)
                    .min_h(128. * h)
                    .on_mount_any(move |tx| {
                        let y = (127. - centre as f32 + 0.5) * h - area * 0.5;
                        tx.scroll_to_instant("visual-keys", 0., y.max(0.));
                        tx.live_only();
                    })
                    .child(keys)
                    .child(labels),
                at,
            )),
        ))
        .child(if id == 0 {
            el().h(26.).center().child(text("Select a group for MIDI learn").font(SMALL).color(DIM()))
        } else {
            button("visual-learn", if s.visual.learn == Some((at, id)) { "Listening…" } else { "MIDI learn" }, s.visual.learn == Some((at, id)))
                .help("Arm this track and play a note to assign it to this group")
                .on_press(move |s: &mut State| s.visual.learn = (s.visual.learn != Some((at, id))).then_some((at, id)))
        })
}

fn thumb(s: &State, p: &Path, w: f32, h: f32) -> El {
    let body = el().size(w, h).fill(WELL()).radius(3.);
    if let Some(strip) = s.thumbs.get(p)
        && let Some(frame) = strip.at(0.)
    {
        body.pixels(frame)
    } else {
        body.center().child(text(if daw_media::is_video(p) { "Video" } else { "Image" }).font(TINY).color(DIM()))
    }
}

fn card(s: &State, at: At, r: &Rack, g: &Group, index: usize, selected: bool) -> El {
    let id = g.id;
    let [x, y] = g.position;
    let tint = colour(index);
    let name = g.name.clone();
    let notes = g.notes.iter().map(|n| note_name(*n)).collect::<Vec<_>>().join("  ");
    let effects = r.effects.iter().filter(|e| e.scope == Scope::Group(id)).count();
    let held = g.notes.iter().any(|n| s.video.held(at.0, at.1, *n));
    let sub = match g.files.len() {
        0 => "Drop media".into(),
        1 => "Single".into(),
        n => format!("{n} · {}", order_name(g.order)),
    };
    let banner = row()
        .gap(6.)
        .center_y()
        .child(el().size(7., 7.).radius(4.).fill(tint))
        .child(text(name.clone()).font(SMALL).color(TEXT()).truncate().grow(1.))
        .child(fx_button(at, id, Scope::Group(id), effects, tint));
    let pictures = if g.files.is_empty() {
        row().h(35.).center().radius(4.).fill(fg(0.04)).child(text("Drop images or video").font(TINY).color(DIM()))
    } else {
        row().gap(4.).children(g.files.iter().take(3).map(|p| {
            thumb(
                s,
                p,
                if g.files.len() == 1 {
                    128.
                } else if g.files.len() == 2 {
                    62.
                } else {
                    40.
                },
                35.,
            )
        }))
    };
    let body = col()
        .key(format!("visual-group-{id}"))
        .size(150., 112.)
        .absolute(10. + x as f32, 10. + y as f32)
        .radius(8.)
        .padding(9.)
        .gap(4.)
        .fill(if held {
            PANEL().mix(tint, 0.19)
        } else if selected {
            PANEL().mix(tint, 0.09)
        } else {
            PANEL()
        })
        .border(
            if held { 2. } else { 1. },
            if held {
                CYAN()
            } else if selected {
                tint
            } else {
                fg(0.19)
            },
        )
        .hover_fill(PANEL().mix(tint, 0.14))
        .child(banner)
        .child(pictures)
        .child(text(if notes.is_empty() { "No notes".into() } else { notes }).font(MONO).color(accent_text(tint)).truncate())
        .child(text(sub).font(TINY).color(DIM()))
        .role("button")
        .focusable(true)
        .press_on_return()
        .label(name)
        .help("Drag onto a note to assign it, or move on the canvas. Drop files here to add media")
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| s.visual.select(at, id))
        .on_key(move |s: &mut State, e: &rune_ui::KeyEvent, _: &mut Tx| {
            if e.key != rune_ui::Key::Escape {
                return false;
            }
            s.visual.clear_group(at);
            true
        })
        .drag_payload(GroupDrag(at, id))
        .drag_preview_opacity(0.6)
        .on_payload_drag_start(move |s: &mut State, _, tx| {
            s.visual.select(at, id);
            s.visual.grab = tx.active_app_drag().map_or([75., 56.], |d| d.grab_offset());
        });
    drop_area(body, at, id)
}

fn board(s: &State, at: At, r: &Rack, id: u32, width: f32, board_h: f32) -> El {
    let mut size = [width.max(620.) + 160., board_h + 120.];
    for pos in r.groups.iter().map(|g| g.position) {
        size[0] = f32::max(size[0], pos[0] as f32 + 178.);
        size[1] = f32::max(size[1], pos[1] as f32 + 140.);
    }
    let dots = crate::theme::memo("visual-grid", (size[0] as u32, size[1] as u32), || {
        let mut dots = Shape::new();
        let step = if size[0] * size[1] > 3_000_000. { 48 } else { 20 };
        for x in (10..size[0] as u32).step_by(step) {
            for y in (10..size[1] as u32).step_by(step) {
                dots = dots.rect([x as f32, y as f32, 1.5, 1.5], fg(0.11));
            }
        }
        canvas(dots.view_box(size[0], size[1])).absolute(0., 0.).size(size[0], size[1])
    });
    let mut cards: Vec<_> = r.groups.iter().enumerate().collect();
    cards.sort_by_key(|(_, g)| g.id == id);
    let content = el()
        .size(size[0], size[1])
        .accepts_payload(move |_: &State, p: &DragPayload| p.downcast_ref::<GroupDrag>().is_some_and(|d| d.0 == at))
        .on_payload_drop_as(move |s: &mut State, d: &GroupDrag, p, _| {
            let [x, y] = s.visual.grab;
            let next = [p.x - x - 10., p.y - y - 10.].map(|v| v.round().clamp(0., 8000.) as u16);
            at.group(s, d.1, "Move visual group", |g| g.position = next);
        })
        .child(dots.key("visual-grid").cursor(Cursor::Grab).on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            if d.phase == Phase::Down {
                tx.read_scroll_offset("visual-board", |s: &mut State, p, _| s.visual.pan = p.map_or([0., 0.], |p| p.offset));
            } else if !d.cancelled() {
                if d.dx.hypot(d.dy) >= 4. {
                    d.data = 1.;
                }
                if d.data == 0. {
                    if d.phase == Phase::Up {
                        s.visual.clear_group(at);
                    }
                    return;
                }
                let [x, y] = s.visual.pan;
                tx.scroll_to_instant("visual-board", x - d.dx, y - d.dy);
            }
        }))
        .children(cards.into_iter().map(|(i, g)| card(s, at, r, g, i, g.id == id)))
        .children(r.groups.is_empty().then(|| text("Add a group to map MIDI notes").font(BODY).color(DIM()).absolute(24., 32.)));
    kit::scroll_bars_xy(
        col()
            .key("visual-board")
            .w(width)
            .min_w(0.)
            .h(board_h)
            .min_h(board_h)
            .radius(8.)
            .fill(WELL())
            .border(1., fg(0.08))
            .scroll_xy()
            .child(content),
    )
}

fn media(s: &State, at: At, g: &Group) -> El {
    let id = g.id;
    let name = if s.visual.rename == Some((at, id)) {
        kit::field::rename(
            kit::field::inline("visual-name", &s.visual.name, |s: &mut State| &mut s.visual.name).min_w(64.).grow(1.),
            move |s: &mut State| {
                s.visual.rename = None;
                let value = s.visual.name.text.trim().to_owned();
                if !value.is_empty() {
                    at.group(s, id, "Rename visual group", |g| g.name = value);
                }
            },
            |s: &mut State| s.visual.rename = None,
        )
    } else {
        let value = g.name.clone();
        row()
            .key("visual-rename")
            .grow(1.)
            .min_w(54.)
            .h(28.)
            .center_y()
            .role("button")
            .focusable(true)
            .press_on_return()
            .label("Rename group")
            .help("Rename group")
            .child(text(value.clone()).font(NAME).color(TEXT()).truncate())
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.visual.rename = Some((at, id));
                s.visual.name = TextEdit::new(value.clone());
                tx.focus("visual-name", false);
            })
    };
    const ORDERS: [Order; 3] = [Order::RoundRobin, Order::Shuffle, Order::Random];
    let order = g.order;
    let header = row()
        .gap(6.)
        .center_y()
        .child(name)
        .child(kit::picker(
            "visual-order",
            order_name(order),
            133.,
            move |_| PopupMenu::picker(ORDERS.map(|v| (order_name(v), order_name(v))), order_name(order)),
            move |s: &mut State, v| {
                if let Some(order) = ORDERS.into_iter().find(|o| order_name(*o) == v) {
                    at.group(s, id, "Visual playback order", |g| g.order = order)
                }
            },
        ))
        .child(
            chip("visual-cycle", "Per note", g.per_note, VIOLET(), "Use a separate sequence for each note", 78.)
                .on_press(move |s: &mut State| at.group(s, id, "Visual cycle", |g| g.per_note = !g.per_note)),
        )
        .child(button("visual-files", "+ Media", true).on_press(move |s: &mut State, tx: &mut Tx| {
            let exts = daw_media::IMAGE_EXTENSIONS.iter().chain(&daw_media::VIDEO_EXTENSIONS);
            let options = rune_ui::FileDialogOptions {
                title: "Add visual media".into(),
                directory: s.browser.dir.clone(),
                filters: vec![("Images and video".into(), exts.map(|x| x.to_string()).collect())],
                ..Default::default()
            };
            tx.open_files(options, move |s: &mut State, result, _| match result {
                Ok(Some(paths)) => at.files(s, id, &paths),
                Ok(None) => {}
                Err(e) => s.notice = Some(e.to_string()),
            })
        }))
        .child(button("visual-delete", "×", false).help("Remove group and its effects").on_press(move |s: &mut State| {
            at.change(s, "Remove visual group", Gesture::Step, |r| {
                r.groups.retain(|g| g.id != id);
                r.effects.retain(|e| e.scope != Scope::Group(id));
            });
            s.visual.clear_group(at);
        }));
    let playing = s.video.playing_file(at.0, at.1, id);
    let files = col().gap(3.).children(g.files.iter().enumerate().map(|(i, p)| {
        let active = playing == Some(i);
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        let action = |n: usize, label: &'static str, help: &'static str| {
            button(&format!("visual-file-{i}-{n}"), label, false).help(help).on_press(move |s: &mut State| {
                at.group(s, id, "Edit visual media", |g| {
                    if i >= g.files.len() {
                        return;
                    }
                    if n == i {
                        g.files.remove(i);
                    } else if n < g.files.len() {
                        g.files.swap(n, i);
                    }
                })
            })
        };
        row()
            .gap(6.)
            .h(33.)
            .center_y()
            .px(5.)
            .fill(if active { CYAN().alpha(0.17) } else { fg(0.035) })
            .radius(5.)
            .child(text(format!("{:02}", i + 1)).font(MONO).color(if active { accent_text(CYAN()) } else { DIM() }))
            .child(thumb(s, p, 48., 27.))
            .child(text(name).font(SMALL).color(TEXT_2()).truncate().min_w(0.).grow(1.))
            .children((i > 0).then(|| action(i - 1, "↑", "Move earlier")))
            .children((i + 1 < g.files.len()).then(|| action(i + 1, "↓", "Move later")))
            .child(action(i, "×", "Remove file"))
    }));
    drop_area(
        col().gap(6.).child(header).child(files).children(g.files.is_empty().then(|| {
            el().h(44.)
                .center()
                .radius(6.)
                .border(1., fg(0.1))
                .child(text("Drop images or videos here, then hold a piano key").font(SMALL).color(DIM()))
        })),
        at,
        id,
    )
}

fn effect(s: &State, at: At, e: &Effect, previous: Option<u32>, next: Option<u32>) -> El {
    let id = e.id;
    let change = move |s: &mut State, i: usize, v: f32, gesture: Gesture| {
        at.change(s, "Video effect", gesture, |r| {
            if let Some(e) = r.effects.iter_mut().find(|e| e.id == id)
                && let Some(value) = e.values.get_mut(i)
            {
                *value = v;
            }
        })
    };
    let move_fx = move |s: &mut State, other: u32| {
        at.change(s, "Move video effect", Gesture::Step, |r| {
            let index = |id| r.effects.iter().position(|e| e.id == id);
            if let (Some(a), Some(b)) = (index(id), index(other)) {
                r.effects.swap(a, b)
            }
        })
    };
    let on = e.get(0) > 0.;
    let lanes = s.project.track(at.0).map_or(&[][..], |t| &t.automation[..]);
    let automation = |i: usize| {
        let target = Target::Param { fx: at.1, param: e.param(i) };
        let active = lanes.iter().any(|l| l.target == target && !l.off);
        let action = if active { "Disable and hide" } else { "Enable and show" };
        chip(&format!("visual-auto-{id}-{i}"), "A", active, AMBER(), format!("{action} {} automation", e.kind.params()[i].name), 22.).on_press(
            move |s: &mut State| {
                if let Err(e) = s.video_automation(at.0, target, !active) {
                    s.notice = Some(e);
                }
            },
        )
    };
    let header = row()
        .gap(5.)
        .center_y()
        .child(
            chip(&format!("visual-on-{id}"), if on { "On" } else { "Off" }, on, TEAL(), "Enable effect", 38.)
                .on_press(move |s: &mut State| change(s, 0, if on { 0. } else { 1. }, Gesture::Step)),
        )
        .child(automation(0))
        .child(text(e.kind.name()).font(NAME).color(if on { TEXT() } else { DIM() }))
        .child(el().grow(1.))
        .children(
            previous.map(|p| button(&format!("visual-prev-{id}"), "↑", false).help("Move earlier").on_press(move |s: &mut State| move_fx(s, p))),
        )
        .children(next.map(|p| button(&format!("visual-next-{id}"), "↓", false).help("Move later").on_press(move |s: &mut State| move_fx(s, p))))
        .child(
            button(&format!("visual-remove-{id}"), "×", false)
                .help("Remove effect")
                .on_press(move |s: &mut State| at.change(s, "Remove video effect", Gesture::Step, |r| r.effects.retain(|e| e.id != id))),
        );
    let knobs = e.kind.params().iter().enumerate().skip(1).map(|(i, p)| {
        let value = e.get(i);
        let range = NumberRange { min: p.min as f64, max: p.max as f64, reset: p.default as f64, per_point: (p.max - p.min) as f64 / 160. };
        let face = kit::value_tile(p.name, p.format(value), 92.);
        let knob = kit::drag_number(&format!("visual-param-{id}-{i}"), value as f64, range, face, p.name, move |s: &mut State, v, g| {
            change(s, i, v as f32, g)
        });
        row().gap(2.).center_y().child(knob).child(automation(i))
    });
    col()
        .gap(6.)
        .padding(10.)
        .radius(8.)
        .fill(PANEL())
        .border(1., fg(0.09))
        .child(header)
        .child(kit::scroll_bar_x(row().key(format!("visual-knobs-{id}")).min_w(0.).gap(8.).pb(8.).scroll_x().children(knobs)))
}

fn chain(s: &State, at: At, r: &Rack, scope: Scope, g: Option<&Group>) -> El {
    let mut header = row().gap(6.).center_y();
    if let Some(g) = g
        && matches!(scope, Scope::Group(_) | Scope::Note(_))
    {
        let id = g.id;
        let notes = g.notes.clone();
        let selected = if let Scope::Note(n) = scope { note_name(n) } else { "Entire group".into() };
        let label = selected.clone();
        header = header
            .child(kit::picker(
                "visual-scope",
                &label,
                150.,
                move |_| {
                    PopupMenu::picker(
                        std::iter::once(("Entire group".to_owned(), "Entire group".to_owned()))
                            .chain(notes.iter().map(|n| (note_name(*n), note_name(*n)))),
                        &selected,
                    )
                },
                move |s: &mut State, v| {
                    let scope = (0..128).find(|n| note_name(*n) == v).map_or(Scope::Group(id), Scope::Note);
                    s.visual.selection.entry(at).or_default().effect = Some(scope);
                },
            ))
            .child(text(g.name.clone()).font(SMALL).color(DIM()).truncate());
    }
    header = header.child(el().grow(1.)).child(kit::on_menu(
        button("visual-add-fx", "+ Add effect", true),
        "visual-add-fx",
        |_| PopupMenu::picker(Kind::ALL.iter().map(|k| (k.name(), k.name())), ""),
        move |s: &mut State, label| {
            if let Some(kind) = Kind::ALL.iter().find(|k| k.name() == label) {
                at.change(s, "Add video effect", Gesture::Step, |r| {
                    r.add_effect(scope, *kind);
                });
            }
        },
    ));
    let fx: Vec<_> = r.effects.iter().filter(|e| e.scope == scope).collect();
    col()
        .gap(8.)
        .child(header)
        .children(fx.is_empty().then(|| el().h(54.).center().child(text("Add an effect to start this chain").font(SMALL).color(DIM()))))
        .children(fx.iter().enumerate().map(|(i, e)| effect(s, at, e, i.checked_sub(1).map(|p| fx[p].id), fx.get(i + 1).map(|e| e.id))))
}

pub fn view(s: &State, track: TrackId, slot: u32, r: &Rack) -> El {
    let at = At(track, slot);
    let sel = s.visual.selection.get(&at).copied().unwrap_or_default();
    let group = match sel.group {
        GroupChoice::First => r.groups.first(),
        GroupChoice::Selected(id) => r.groups.iter().find(|g| g.id == id),
        GroupChoice::None => None,
    };
    let id = group.map_or(0, |g| g.id);
    let mut top = row().gap(8.).center_y().child(text(if r.sampler { SAMPLER } else { VIDEO_FX }).font(NAME).color(TEXT()));
    if r.sampler {
        top = top.child(button("visual-add", "+ Group", true).on_press(move |s: &mut State, tx: &mut Tx| {
            at.new_group(s, tx, None);
        }));
        if !r.groups.is_empty() {
            let mut options = vec![("0".to_owned(), "None".to_owned())];
            options.extend(r.groups.iter().enumerate().map(|(i, g)| (g.id.to_string(), format!("{}  {}", i + 1, g.name))));
            top = top.child(kit::picker(
                "visual-select",
                group.map_or("None", |g| &g.name),
                136.,
                move |_| PopupMenu::picker(options.clone(), &id.to_string()),
                move |s: &mut State, p| match p.parse() {
                    Ok(0) => s.visual.clear_group(at),
                    Ok(id) => s.visual.select(at, id),
                    Err(_) => {}
                },
            ));
        }
    }
    top = top.child(el().grow(1.)).child(super::fx_kit::full_screen_button(s.chain_full(Some(track))));
    let [w, h] = s.chain_editor(Some(track)).fx_lives.room.get();
    let width = w.max(if r.sampler { 652. } else { 410. });
    let column = (width - 430.).min(260.);
    let height = (h - 6.).max(if r.sampler { 310. } else { 180. });
    let right = width - if r.sampler { column + 24. } else { 12. };
    let mut page = col().gap(8.).w(right).min_w(0.).child(top.h(32.));
    if r.sampler {
        let selected = match sel.effect {
            Some(Scope::Group(_)) if id != 0 => Some(Scope::Group(id)),
            Some(Scope::Note(n)) if group.is_some_and(|g| g.notes.contains(&n)) => sel.effect,
            Some(Scope::Output | Scope::Track) => sel.effect,
            _ => None,
        };
        let tab = |key: &str, title: &str, target: Option<Scope>| {
            button(key, title, selected == target || matches!((selected, target), (Some(Scope::Note(_)), Some(Scope::Group(_))))).on_press(
                move |s: &mut State| {
                    let sel = s.visual.selection.entry(at).or_default();
                    sel.effect = target;
                    sel.collapsed = false;
                },
            )
        };
        let (icon, help) =
            if sel.collapsed { (kit::icon::CHEVRON_RIGHT, "Expand inspector") } else { (kit::icon::CHEVRON_DOWN, "Collapse inspector") };
        let toggle = kit::ghost_button("visual-collapse", icon, 26., help).on_press(move |s: &mut State| {
            let sel = s.visual.selection.entry(at).or_default();
            sel.collapsed = !sel.collapsed;
        });
        let tools = row()
            .h(26.)
            .gap(5.)
            .children((group.is_some() || selected.is_some()).then_some(toggle))
            .children(group.map(|_| tab("visual-media", "Media", None)))
            .children(group.map(|_| tab("visual-group-fx", "Group / note FX", Some(Scope::Group(id)))))
            .child(tab("visual-output", "Sampler FX", Some(Scope::Output)))
            .child(tab("visual-track", "Track FX", Some(Scope::Track)));
        let inspector = if sel.collapsed || (group.is_none() && selected.is_none()) { 0. } else { (height * 0.35).clamp(100., 350.) };
        let board_h = height - 74. - if inspector > 0. { inspector + 8. } else { 0. };
        page = page.child(board(s, at, r, id, right, board_h)).child(tools);
        if inspector > 0. {
            let body = match selected {
                Some(scope) => chain(s, at, r, scope, group),
                None => media(s, at, group.unwrap()),
            };
            page = page.child(kit::scroll_bar(
                col().key("visual-inspector").w(right).h(inspector).min_h(0.).scroll(rune_ui::ScrollSpec::default()).pr(10.).child(body),
            ));
        }
    } else {
        page = page.child(chain(s, at, r, Scope::Track, None));
    }
    let content = row().gap(12.).w(width).children(r.sampler.then(|| keys(s, at, r, id, [column, height], sel.centre.unwrap_or(60)))).child(page);
    kit::scroll_bars_xy(col().key("fx-editor").grow(1.).min_w(0.).min_h(0.).scroll_xy().child(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::{click_with, drag_with, middle, rect};
    use rune_ui::{Env, Runtime};

    fn window(size: (f32, f32), scale: f32, light: bool) -> Runtime<State> {
        editor_window::<false>(size, scale, light)
    }

    fn editor_window<const SOURCE: bool>(size: (f32, f32), scale: f32, light: bool) -> Runtime<State> {
        let mut s = State::new();
        s.add_track();
        let id = s.project.tracks[0].id;
        s.add_instrument(id, SAMPLER);
        let rack = s.project.tracks[0].fx[0].visual.as_mut().unwrap();
        rack.groups[0].name = "Long group name for a set of alternate camera angles".into();
        rack.groups[0].files.push("shot.jpg".into());
        rack.add_effect(Scope::Group(1), Kind::PanZoom);
        let mut rt = Runtime::new(
            s,
            move |s, cx| {
                let size = cx.window_size();
                s.fx_ui.fx_lives.room.set([size.0, size.1]);
                let body = super::super::fx::editor(s, s.selected, Some(0));
                if SOURCE {
                    body.child(el().key("media-source").size(72., 28.).absolute(840., 64.).drag_payload(MediaDrag(vec![
                        "Scene.mp4".into(),
                        "beat.wav".into(),
                        "Sea.jpg".into(),
                    ])))
                } else {
                    body
                }
            },
            size,
            Env::new(!light, scale),
        );
        rt.frame(0.);
        rt.frame(0.1);
        rt
    }

    #[test]
    fn visual_controls_fit_and_audition_only_while_held() {
        for (size, scale) in [((656., 356.), 1.), ((1100., 720.), 1.), ((1366., 768.), 1.), ((1920., 1080.), 1.), ((1280., 720.), 1.5)] {
            for light in [false, true] {
                let mut rt = window(size, scale, light);
                for key in
                    ["visual-keys", "visual-board", "visual-files", "visual-learn", "visual-delete", "visual-group-1", "visual-up", "visual-add"]
                {
                    let [x, y, w, h] = rect(&rt, key);
                    assert!(
                        w > 0. && h > 0. && x >= 0. && x + w <= size.0 + 1. && y >= 0. && y + h <= size.1 + 1.,
                        "{key} at {x}, {y}, {w}, {h} in {size:?}"
                    );
                }
                let [x, y, _, _] = rect(&rt, "visual-keys");
                let [_, my, _, mh] = rect(&rt, "visual-map-60");
                let [nx, ny, nw, _] = rect(&rt, "visual-name-60");
                assert!(ny == my && nw > 40. && nx + nw <= rect(&rt, "visual-map-60")[0]);
                let pitch_y = my + mh * 0.5;
                assert!(y + rect(&rt, "visual-keys")[3] > size.1 - 46.);
                rt.pointer_down(x + 10., pitch_y);
                rt.frame(0.2);
                let track = &rt.state.project.tracks[0];
                let (id, slot) = (track.id, track.fx[0].id);
                assert!(rt.state.video.held(id, slot, 60));
                rt.pointer_up(x + 10., pitch_y);
                rt.frame(0.3);
                assert!(!rt.state.video.held(id, slot, 60));
            }
        }
    }

    #[test]
    fn keyboard_scroll_keeps_assignments_aligned_and_the_canvas_still() {
        let mut rt = window((1100., 720.), 1., false);
        let board = rect(&rt, "visual-board");
        let [x, y, _, _] = rect(&rt, "visual-keys");
        let offset = |rt: &Runtime<State>| rt.scroll_offset_f64("visual-keys").unwrap().1;
        let start = offset(&rt);
        assert!(start > 0.);
        let before = rect(&rt, "visual-map-60")[1];
        rt.wheel(x + 20., y + 80., 80.);
        rt.frame(0.3);
        rt.frame(0.6);
        assert_ne!(offset(&rt), start);
        assert_ne!(rect(&rt, "visual-map-60")[1], before);
        assert_eq!(rect(&rt, "visual-board"), board);
        let after_wheel = offset(&rt);
        rt.wheel_xy(x + 110., y + 80., 0., -22.5);
        rt.frame(0.7);
        rt.frame(0.9);
        assert_ne!(offset(&rt), after_wheel);

        let [x, y, w, h] = rect(&rt, "visual-keys");
        let bar_x = x + w - 5.;
        let mut clock = 1.;
        for (target, key) in [(y - 20., "visual-map-127"), (y + h + 20., "visual-map-0")] {
            let thumb = y + (offset(&rt) as f32 + h * 0.5) * h / (128. * KEY_HEIGHT);
            rt.pointer_move(bar_x, thumb);
            rt.frame(clock);
            rt.frame(clock + 0.3);
            rt.pointer_down(bar_x, thumb);
            rt.pointer_move(bar_x, target);
            rt.frame(clock + 0.4);
            rt.pointer_up(bar_x, target);
            rt.frame(clock + 0.5);
            let [_, top, _, row_h] = rect(&rt, key);
            assert!(top >= y - 1. && top + row_h <= y + h + 1., "{key} at {top} after dragging to {target}");
            assert_eq!(rect(&rt, "visual-board"), board);
            clock += 1.;
        }
    }

    fn rack(rt: &Runtime<State>) -> &Rack {
        rt.state.project.tracks[0].fx[0].visual.as_deref().unwrap()
    }

    #[test]
    fn group_drag_assigns_the_highlighted_key_without_moving_the_card() {
        let mut rt = window((1100., 720.), 1., false);
        let before = rack(&rt).clone();
        let (x, y) = middle(&rt, "visual-group-1");
        let target = (rect(&rt, "visual-keys")[0] + 10., middle(&rt, "visual-map-65").1);
        rt.pointer_down(x, y);
        rt.pointer_move(target.0, target.1);
        rt.frame(0.3);
        assert_eq!(rt.state.visual.drop_note.map(|(_, pitch)| pitch), Some(65));
        rt.key(rune_ui::KeyEvent { key: rune_ui::Key::Escape, mods: Default::default() });
        rt.frame(0.4);
        assert!(rt.state.visual.drop_note.is_none());
        assert_eq!(*rack(&rt), before);
        let mut clock = 0.6;
        drag_with(&mut rt, "visual-group-1", (target.0 - x, target.1 - y), Default::default(), &mut clock);
        assert_eq!(rack(&rt).groups[0].notes, [60, 65]);
        assert_eq!(rack(&rt).groups[0].position, before.groups[0].position);
        assert_eq!(rack(&rt).effects, before.effects);
        assert!(rt.state.visual.drop_note.is_none());
        rt.update(|s, _| s.undo());
        assert_eq!(*rack(&rt), before);
    }

    #[test]
    fn a_single_image_on_the_starter_key_fills_the_card_and_an_empty_rack_accepts_drops() {
        let mut rt = window((656., 356.), 1., false);
        rt.update(|s, _| *s.project.tracks[0].fx[0].visual.as_deref_mut().unwrap() = Rack::new(true));
        rt.frame(0.2);
        let x = rect(&rt, "visual-keys")[0] + 11.;
        let y = middle(&rt, "visual-map-60").1;
        rt.drop_files(vec!["Opening shot.png".into()], Some((x, y)));
        rt.frame(0.3);
        let groups = &rack(&rt).groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].notes, [60]);
        assert_eq!(groups[0].name, "Opening shot");
        assert_eq!(groups[0].files, [PathBuf::from("Opening shot.png")]);
        let mut time = 0.4;
        click_with(&mut rt, "visual-delete", Default::default(), &mut time);
        assert!(rack(&rt).groups.is_empty());
        let y = middle(&rt, "visual-map-61").1;
        rt.drop_files(vec!["New shot.mov".into()], Some((x, y)));
        rt.frame(1.1);
        let groups = &rack(&rt).groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].notes, [61]);
        assert_eq!(groups[0].files, [PathBuf::from("New shot.mov")]);
    }

    #[test]
    fn external_media_drop_on_a_mapped_note_preserves_the_old_group_and_is_undoable() {
        let mut rt = window((1100., 720.), 1.5, true);
        let mut clock = 0.2;
        click_with(&mut rt, "visual-map-63", Default::default(), &mut clock);
        click_with(&mut rt, "visual-collapse", Default::default(), &mut clock);
        let before = rack(&rt).clone();
        let target = Some(middle(&rt, "visual-name-60"));
        rt.drop_files(vec!["skip.wav".into()], target);
        rt.frame(1.6);
        assert_eq!(*rack(&rt), before);
        let files = vec![PathBuf::from("images/Still.png"), PathBuf::from("motion.mov")];
        rt.drag_files(files.clone(), target);
        rt.frame(1.7);
        assert_eq!(rt.state.visual.drop_note.map(|(_, pitch)| pitch), Some(60));
        rt.drop_files(files.clone(), target);
        rt.frame(1.8);
        assert!(rt.state.visual.drop_note.is_none());
        let groups = &rack(&rt).groups;
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].notes, [63]);
        assert_eq!(groups[0].files, before.groups[0].files);
        assert_eq!(groups[1].notes, [60]);
        assert_eq!(groups[1].name, "Still");
        assert_eq!(groups[1].files, files);
        assert_eq!(groups[1].order, Order::RoundRobin);
        assert!(rect(&rt, "visual-inspector")[3] > 0.);
        rt.update(|s, _| s.undo());
        assert_eq!(*rack(&rt), before);
    }

    #[test]
    fn browser_drop_on_scrolled_keyboard_and_effect_shortcuts_target_the_right_scope() {
        let mut rt = editor_window::<true>((1100., 720.), 1., false);
        rt.update(|_, tx| tx.scroll_to_instant("visual-keys", 0., 0.));
        rt.frame(0.3);
        let (x, y) = middle(&rt, "media-source");
        let (a, b) = middle(&rt, "visual-map-120");
        let mut clock = 0.4;
        drag_with(&mut rt, "media-source", (a - x, b - y), Default::default(), &mut clock);
        assert_eq!(rack(&rt).groups.len(), 2);
        let g = &rack(&rt).groups[1];
        assert_eq!(g.notes, [120]);
        assert_eq!(g.name, "Scene");
        assert_eq!(g.files, [PathBuf::from("Scene.mp4"), PathBuf::from("Sea.jpg")]);
        let id = g.id;
        for (key, scope) in [
            ("visual-note-effects-120", Scope::Note(120)),
            ("visual-group-effects-3", Scope::Group(id)),
            ("visual-output", Scope::Output),
            ("visual-track", Scope::Track),
        ] {
            click_with(&mut rt, "visual-collapse", Default::default(), &mut clock);
            click_with(&mut rt, key, Default::default(), &mut clock);
            click_with(&mut rt, "visual-add-fx", Default::default(), &mut clock);
            rt.resolve_popup(Some("Crop")).unwrap();
            clock += 0.2;
            rt.frame(clock);
            assert_eq!(rack(&rt).effects.last().unwrap().scope, scope);
        }
    }

    #[test]
    fn clear_selection_preserves_notes_and_both_fx_shortcuts() {
        let mut rt = window((1100., 720.), 1., false);
        let mut clock = 0.2;
        let before = rack(&rt).clone();
        let has = |rt: &Runtime<State>, key: &str| rt.elements().iter().any(|el| el.key.as_deref() == Some(key));
        click_with(&mut rt, "visual-learn", Default::default(), &mut clock);
        let [x, y, w, _] = rect(&rt, "visual-board");
        drag_with(&mut rt, (x + w - 60., y + 60.), (-40., 0.), Default::default(), &mut clock);
        assert!(has(&rt, "visual-media"));
        click_with(&mut rt, (x + w - 60., y + 60.), Default::default(), &mut clock);
        assert!(rt.state.visual.learn.is_none());
        assert!(!has(&rt, "visual-inspector"));
        assert!(!has(&rt, "visual-learn"));
        assert!(has(&rt, "visual-name-60"));
        assert!(has(&rt, "visual-track"));
        click_with(&mut rt, "visual-note-effects-60", Default::default(), &mut clock);
        assert!(has(&rt, "visual-scope"));
        assert!(!has(&rt, "visual-param-2-2"));
        click_with(&mut rt, "visual-select", Default::default(), &mut clock);
        rt.resolve_popup(Some("0")).unwrap();
        clock += 0.2;
        rt.frame(clock);
        assert!(!has(&rt, "visual-inspector"));
        click_with(&mut rt, "visual-group-effects-1", Default::default(), &mut clock);
        assert!(has(&rt, "visual-param-2-2"));
        assert_eq!(*rack(&rt), before);
    }

    #[test]
    fn visual_automation_toggle_preserves_points_and_restores_manual_values() {
        use daw_core::{Lane, Point};
        let mut rt = window((1100., 720.), 1., false);
        let mut clock = 0.2;
        click_with(&mut rt, "visual-group-effects-1", Default::default(), &mut clock);
        let zoom = "visual-auto-2-2";
        click_with(&mut rt, zoom, Default::default(), &mut clock);
        let t = &rt.state.project.tracks[0];
        let id = t.id;
        assert!(t.show_automation);
        let value = |rt: &Runtime<State>| {
            let t = &rt.state.project.tracks[0];
            rack(rt).effects[0].evaluate(t.fx[0].id, &t.automation, 0.5).values[2]
        };
        let base = value(&rt);
        rt.update(|s, _| {
            let mut lanes = s.project.tracks[0].automation.clone();
            lanes[0].curve.insert(Point::new(0., 2.6));
            s.set_automation(id, lanes);
        });
        assert_eq!(value(&rt), 2.6);
        click_with(&mut rt, zoom, Default::default(), &mut clock);
        assert_eq!(value(&rt), base);
        assert!(!rt.state.project.tracks[0].show_automation);
        rt.update(|s, _| s.undo());
        assert!(rt.state.project.tracks[0].show_automation);
        assert_eq!(value(&rt), 2.6);
        rt.update(|s, _| {
            let mut lanes = s.project.tracks[0].automation.clone();
            lanes.push(Lane::new(Target::Pan));
            s.set_automation(id, lanes);
        });
        clock += 0.2;
        rt.frame(clock);
        click_with(&mut rt, zoom, Default::default(), &mut clock);
        let t = &rt.state.project.tracks[0];
        assert!(t.show_automation);
        assert_eq!(value(&rt), base);
        use super::super::automation::{ADD_H, LANE_H, height};
        assert_eq!(height(t), ADD_H + LANE_H);
        assert_eq!(t.automation.len(), 2);
        let reload = daw_core::file::from_str(&daw_core::file::to_string(&rt.state.project).unwrap()).unwrap();
        assert_eq!(reload.tracks[0].automation, t.automation);
        click_with(&mut rt, zoom, Default::default(), &mut clock);
        assert_eq!(value(&rt), 2.6);
        assert_eq!(height(&rt.state.project.tracks[0]), ADD_H + 2. * LANE_H);
        assert_eq!(rt.state.project.tracks[0].automation.len(), 2);
    }

    #[test]
    fn visual_canvas_drag_mapping_and_automation_use_project_edits() {
        let mut rt = window((1100., 720.), 1., false);
        let mut clock = 0.2;
        let before = rect(&rt, "visual-board")[3];
        let keys = rect(&rt, "visual-keys");
        click_with(&mut rt, "visual-collapse", Default::default(), &mut clock);
        assert!(rect(&rt, "visual-board")[3] > before + 100.);
        assert_eq!(rect(&rt, "visual-keys"), keys);
        assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some("visual-inspector")));
        click_with(&mut rt, "visual-media", Default::default(), &mut clock);
        assert_eq!(rect(&rt, "visual-board")[3], before);
        let [x, y, _, _] = rect(&rt, "visual-group-1");
        drag_with(&mut rt, (x + 28., y + 34.), (215., 65.), Default::default(), &mut clock);
        assert_eq!(rack(&rt).groups[0].position, [215, 65]);
        click_with(&mut rt, "visual-map-62", Default::default(), &mut clock);
        assert_eq!(rack(&rt).groups[0].notes, [60, 62]);
        click_with(&mut rt, "visual-add", Default::default(), &mut clock);
        click_with(&mut rt, "visual-name-62", Default::default(), &mut clock);
        assert_eq!(rack(&rt).groups[0].notes, [60, 62]);
        click_with(&mut rt, "visual-group-fx", Default::default(), &mut clock);
        click_with(&mut rt, "visual-auto-2-2", Default::default(), &mut clock);
        let track = &rt.state.project.tracks[0];
        assert_eq!(track.automation[0].target, Target::Param { fx: track.fx[0].id, param: 34 });
    }
}
