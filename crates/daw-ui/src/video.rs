//! Video: the Video panel's picture at the playhead, thumbnails along video items, and rendering
//! to a video file. Decoding runs on threads of its own so playback never waits on it.

use daw_core::Project;
use daw_core::video::VideoSpec;
use daw_media::{Frames, VideoInfo, is_video};
use rune_ui::{Pixels, Waker};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

/// The largest picture the Video panel decodes; the GPU scales it to the panel.
const MONITOR_MAX: (u32, u32) = (1920, 1080);

/// The size the Video panel decodes `info`'s pictures at: their own, up to [`MONITOR_MAX`].
fn largest(info: &VideoInfo) -> (u32, u32) {
    (info.width.min(MONITOR_MAX.0), info.height.min(MONITOR_MAX.1))
}

/// How the Video panel shows pictures: through the project's preferred size when it resizes
/// to it (the box and whether pictures letterbox in it), and with smooth filtering or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Look {
    resize: Option<((u32, u32), bool)>,
    smooth: bool,
}

impl Look {
    fn of(project: &Project) -> Look {
        Look { resize: project.video.resize_box(), smooth: project.video.smooth }
    }
}

mod routing;
use daw_media::Image;
use routing::{Layer, Live, Timeline};

#[derive(Clone, PartialEq)]
struct Want {
    layers: Vec<Layer>,
    look: Look,
}

type Decoders = HashMap<PathBuf, Option<Frames>>;
#[derive(Clone, Copy)]
struct Canvas {
    size: (u32, u32),
    par: f64,
    keep: bool,
    transparent: bool,
}

fn decode(open: &mut Decoders, want: &Want, mut canvas: Option<Canvas>) -> Option<Image> {
    let mut composite: Option<Image> = None;
    for layer in &want.layers {
        if open.len() >= 16 && !open.contains_key(&layer.path) {
            open.retain(|p, _| want.layers.iter().any(|l| l.path == *p));
        }
        let Some(frames) = open.entry(layer.path.clone()).or_insert_with(|| Frames::open(&layer.path).ok()) else { continue };
        frames.smooth = want.look.smooth;
        let secs = if layer.sampler && frames.info.secs > 0. { layer.secs.rem_euclid(frames.info.secs) } else { layer.secs };
        let target = *canvas.get_or_insert_with(|| {
            let size = match want.look.resize {
                None => daw_media::fit(frames.info.aspect(), largest(&frames.info)),
                Some(((w, h), _)) if w <= MONITOR_MAX.0 && h <= MONITOR_MAX.1 => (w.max(2), h.max(2)),
                Some(((w, h), _)) => daw_media::fit(w as f32 / h.max(1) as f32, MONITOR_MAX),
            };
            Canvas { size, par: 1., keep: true, transparent: false }
        });
        let (x0, y0, w, h) = daw_core::video::place(frames.info.aspect() as f64 / target.par, target.size, target.keep, want.look.resize);
        let Some(mut img) = frames.at_size(secs, (w, h)) else { continue };
        daw_media::visual::process(&mut img, &layer.stack);
        if target.size != (img.width, img.height) {
            let (width, height) = target.size;
            let clear = target.transparent || layer.stack.iter().any(|fx| fx.kind == daw_core::fx::visual::Kind::Opacity);
            let mut rgba = [0, 0, 0, if clear { 0 } else { 255 }].repeat(width as usize * height as usize);
            for (y, row) in img.rgba.chunks_exact(img.width as usize * 4).enumerate() {
                let at = ((y0 as usize + y) * width as usize + x0 as usize) * 4;
                rgba[at..at + row.len()].copy_from_slice(row);
            }
            img = Image { width, height, rgba };
        }
        if let Some(top) = &mut composite {
            for (a, b) in top.rgba.as_chunks_mut::<4>().0.iter_mut().zip(img.rgba.as_chunks::<4>().0) {
                if a[3] == 255 || b[3] == 0 {
                    continue;
                }
                if a[3] == 0 {
                    *a = *b;
                    continue;
                }
                let front = a[3] as u32 * 255;
                let back = (255 - a[3] as u32) * b[3] as u32;
                let sum = front + back;
                for i in 0..3 {
                    a[i] = ((a[i] as u32 * front + b[i] as u32 * back + sum / 2) / sum) as u8;
                }
                a[3] = ((sum + 127) / 255) as u8;
            }
        } else {
            composite = Some(img)
        }
        if want.layers.len() == 1 || composite.as_ref()?.rgba.iter().skip(3).step_by(4).all(|&a| a == 255) {
            break;
        }
    }
    composite
}

pub struct Monitor {
    pub pixels: Pixels,
    want: Arc<(Mutex<Option<Want>>, Condvar)>,
    last: Option<Want>,
    live: Live,
    timeline: Option<Timeline>,
    pub showing: Option<(PathBuf, f64)>,
    pub fitted: Option<(u32, u32)>,
}

impl Default for Monitor {
    fn default() -> Self {
        Monitor { pixels: Pixels::new(), want: Arc::default(), last: None, showing: None, fitted: None, live: Live::default(), timeline: None }
    }
}

impl Monitor {
    pub fn follow(&mut self, project: &Project, secs: f64, playing: bool, visible: bool) -> bool {
        if !playing && !visible && self.timeline.is_none() {
            return false;
        }
        let timeline = self.timeline.get_or_insert_with(|| Timeline::new(project));
        let keys_changed = timeline.sync_keys(secs, playing);
        if !visible {
            return keys_changed;
        }
        let mut layers = timeline.layers(project, secs, playing, &self.live);
        let changed = keys_changed || layers.is_empty() != self.showing.is_none();
        self.showing = layers.first().map(|l| (l.path.clone(), l.secs));
        if layers.is_empty() {
            if self.last.take().is_some() {
                self.want.0.lock().unwrap_or_else(|e| e.into_inner()).take();
            }
            return changed;
        }
        for layer in &mut layers {
            layer.secs = (layer.secs * 240.).floor() / 240.;
        }
        let next = Want { layers, look: Look::of(project) };
        if self.last.as_ref() != Some(&next) {
            self.last = Some(next.clone());
            self.start();
            *self.want.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
            self.want.1.notify_one();
        }
        changed
    }

    pub fn show_now(&mut self, project: &Project, secs: f64) {
        let layers = Timeline::new(project).layers(project, secs, true, &self.live);
        self.showing = layers.first().map(|l| (l.path.clone(), l.secs));
        if let Some(img) = decode(&mut Decoders::new(), &Want { layers, look: Look::of(project) }, None) {
            self.pixels.set(img.width, img.height, img.rgba);
        }
    }

    fn start(&mut self) {
        if Arc::strong_count(&self.want) > 1 {
            return;
        }
        let (want, pixels) = (self.want.clone(), self.pixels.clone());
        let _ = std::thread::Builder::new().name("video".into()).spawn(move || {
            let mut open = Decoders::new();
            loop {
                let next = {
                    let mut w = want.0.lock().unwrap_or_else(|e| e.into_inner());
                    while w.is_none() {
                        w = want.1.wait(w).unwrap_or_else(|e| e.into_inner());
                    }
                    w.take().expect("waited for it")
                };
                let image = decode(&mut open, &next, None);
                if want.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|w| w.layers[0].path != next.layers[0].path) {
                    continue;
                }
                if let Some(img) = image {
                    pixels.set(img.width, img.height, img.rgba);
                } else {
                    pixels.set(1, 1, vec![0, 0, 0, 255]);
                }
            }
        });
    }
}

/// Thumbnails along one video file, every `step` seconds from its start.
pub struct Strip {
    pub info: VideoInfo,
    pub step: f64,
    pub frames: Vec<Pixels>,
}

impl Strip {
    /// The thumbnail nearest `secs` into the file.
    pub fn at(&self, secs: f64) -> Option<&Pixels> {
        let i = (secs / self.step).round().max(0.0) as usize;
        self.frames.get(i.min(self.frames.len().saturating_sub(1)))
    }
}

/// How tall thumbnails are decoded, in pixels.
const THUMB_H: u32 = 96;

/// Thumbnail strips for the video files on the timeline, made in the background as they're
/// first asked for.
pub struct Thumbs {
    strips: RefCell<HashMap<PathBuf, Option<Arc<Strip>>>>,
    to: Sender<PathBuf>,
    from: Receiver<(PathBuf, Option<Strip>)>,
}

impl Thumbs {
    pub fn new(wake: Option<Waker>) -> Thumbs {
        let (to, jobs) = mpsc::channel::<PathBuf>();
        let (done, from) = mpsc::channel();
        let _ = std::thread::Builder::new().name("thumbnails".into()).spawn(move || {
            for path in jobs {
                let strip = strip(&path);
                if done.send((path, strip)).is_err() {
                    return;
                }
                if let Some(w) = &wake {
                    w();
                }
            }
        });
        Thumbs { strips: RefCell::default(), to, from }
    }

    /// `path`'s thumbnails, or none yet (asking for them the first time).
    pub fn get(&self, path: &Path) -> Option<Arc<Strip>> {
        let mut strips = self.strips.borrow_mut();
        match strips.get(path) {
            Some(s) => s.clone(),
            None => {
                strips.insert(path.to_path_buf(), None);
                let _ = self.to.send(path.to_path_buf());
                None
            }
        }
    }

    /// Make `path`'s thumbnails now, on this thread: for headless scenes.
    pub fn prime(&self, path: &Path) {
        self.strips.borrow_mut().insert(path.to_path_buf(), strip(path).map(Arc::new));
    }

    /// Take finished strips. Returns whether any arrived.
    pub fn poll(&self) -> bool {
        let mut any = false;
        for (path, strip) in self.from.try_iter() {
            self.strips.borrow_mut().insert(path, strip.map(Arc::new));
            any = true;
        }
        any
    }
}

fn strip(path: &Path) -> Option<Strip> {
    let mut frames = Frames::open(path).ok()?;
    let info = frames.info;
    if daw_media::is_image(path) {
        let img = frames.at(0., (512, THUMB_H))?;
        return Some(Strip { info, step: 1., frames: vec![Pixels::from_rgba(img.width, img.height, img.rgba)] });
    }
    let secs = if info.secs > 0.0 { info.secs } else { 1.0 };
    let step = (secs / 240.0).max(0.5);
    let count = ((secs / step).ceil() as usize).max(1);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let img = frames.near(i as f64 * step, THUMB_H)?;
        out.push(Pixels::from_rgba(img.width, img.height, img.rgba));
    }
    Some(Strip { info, step, frames: out })
}

/// Write `audio`, rendered from `start` seconds into the project, as video with the timeline's
/// pictures from there on, at `video`'s size and frame rate. Each picture goes into the frame
/// at the project's preferred size first when project resizing is enabled,
/// then with letterboxing or stretching according to `video`.
pub fn render(project: &Project, video: &VideoSpec, rate: u32, audio: &[f32], path: &Path, start: f64, progress: impl FnMut(f32)) -> Result<(), String> {
    let size = video.size();
    let (num, den) = video.fps_ratio();
    let (pn, pd) = video.pixel_aspect();
    let par = pn as f64 / pd as f64;
    let resize = project.video.resize_box().map(|((w, h), letterbox)| (((w as f64 / par).round() as u32, h), letterbox));
    let mut open: HashMap<PathBuf, Option<Frames>> = HashMap::new();
    let out = daw_media::VideoOut {
        width: size.0,
        height: size.1,
        fps: daw_media::video::Rational(num, den),
        kbps: video.kbps,
        quality: video.quality,
        codec: video.codec,
        colorspace: project.video.colorspace,
        gamut: project.video.gamut,
        audio: video.audio,
        audio_kbps: video.audio_kbps,
        pixel_aspect: daw_media::video::Rational(pn, pd),
        gif_low_bits: video.gif_low_bits,
        gif_transparency: video.gif_transparency,
    };
    let timeline = Timeline::new(project);
    let live = Live::default();
    let look = Look { smooth: project.video.smooth, resize };
    let alpha = video.codec == daw_core::video::VideoCodec::Gif && video.gif_transparency;
    let canvas = Canvas { size, par, keep: video.keep_aspect, transparent: alpha };
    daw_media::write_video(
        path,
        rate,
        audio,
        out,
        |t, buf| {
            let layers = timeline.layers(project, start + t, true, &live);
            if layers.is_empty() {
                return;
            }
            let want = Want { layers, look };
            if let Some(img) = decode(&mut open, &want, Some(canvas)) {
                buf.copy_from_slice(&img.rgba);
                if !alpha && want.layers.iter().any(|l| l.sampler || !l.stack.is_empty()) {
                    for pixel in buf.as_chunks_mut::<4>().0 {
                        let alpha = pixel[3] as u16;
                        if alpha != 255 {
                            for v in &mut pixel[..3] {
                                *v = ((*v as u16 * alpha + 127) / 255) as u8;
                            }
                            pixel[3] = 255;
                        }
                    }
                }
            }
        },
        progress,
    )
    .map_err(|e| e.to_string())
}

/// Where a render's video size and frame rate can be taken from, as the video settings
/// menu offers, and the timeline's largest as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VideoFrom {
    /// The picture showing at the edit cursor, as the "Get width/height/framerate from
    /// current video item".
    Cursor,
    /// The project's preferred video size (0 × 0 when unset) and its frame rate.
    Project,
    /// The largest picture and the highest frame rate among the timeline's videos and images.
    Timeline,
}

/// A picture file's size and, for a video, its frame rate.
pub fn picture_info(path: &Path) -> Option<(u32, u32, Option<f64>)> {
    let info = Frames::open(path).ok()?.info;
    Some((info.width, info.height, (!daw_media::is_image(path)).then(|| f64::from(info.fps))))
}

/// The size and frame rate `from` gives for `project` with the edit cursor at `cursor`: none
/// when there's no picture to take them from.
pub fn video_from(project: &Project, cursor: f64, from: VideoFrom) -> Option<((u32, u32), Option<f64>)> {
    match from {
        VideoFrom::Cursor => Timeline::new(project).layers(project,cursor,true,&Live::default()).iter().find_map(|l|picture_info(&l.path)).map(|(w, h, fps)| ((w, h), fps)),
        VideoFrom::Project => Some((project.video.size.unwrap_or((0, 0)), Some(project.frame_rate.fps()))),
        VideoFrom::Timeline => {
            let mut seen = std::collections::HashSet::new();
            daw_core::video::largest(project.pictures(is_video).filter(|p| seen.insert(*p)).filter_map(picture_info))
        }
    }
}

/// Whether `path` names a video file a render can write.
pub fn renders_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| daw_media::RENDER_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::Item;

    /// A second of `color` at `size` and `fps`.
    fn clip(path: &Path, size: (u32, u32), fps: i32, color: [u8; 3]) {
        let out = daw_media::VideoOut { width: size.0, height: size.1, fps: daw_media::video::Rational(fps, 1), ..Default::default() };
        let [r, g, b] = color;
        daw_media::write_video(path, 48_000, &vec![0.0; 48_000 * 4], out, |_, buf| buf.as_chunks_mut::<4>().0.fill([r, g, b, 255]), |_| {}).unwrap();
    }

    fn red(path: &Path) {
        clip(path, (160, 90), 25, [230, 20, 20]);
    }

    fn spec(width: u32, height: u32, fps: f64) -> VideoSpec {
        VideoSpec { width, height, fps, ..Default::default() }
    }

    /// The color at `(x, y)` of the frame `t` seconds into `f`.
    fn at(f: &mut Frames, t: f64, x: u32, y: u32) -> [u8; 3] {
        let (w, h) = (f.info.width, f.info.height);
        let img = f.at_size(t, (w, h)).unwrap();
        let i = ((y * w + x) * 4) as usize;
        [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]]
    }

    fn black(c: [u8; 3]) -> bool {
        c.iter().all(|v| *v < 30)
    }

    fn reddish(c: [u8; 3]) -> bool {
        c[0] > 170 && c[1] < 80 && c[2] < 80
    }

    fn bluish(c: [u8; 3]) -> bool {
        c[2] > 170 && c[0] < 80
    }

    fn sampler(notes: Vec<daw_core::Note>, files: Vec<PathBuf>) -> Project {
        let mut p = Project::default();
        let mut track = p.new_track();
        let mut slot = daw_core::FxSlot::visual(true);
        slot.id = 4;
        let rack = slot.visual.as_mut().unwrap();
        rack.groups[0].files = files;
        rack.assign(62, Some(1));
        track.fx.push(slot);
        track.items.push(Item::midi(0., 4., notes));
        p.tracks.push(track);
        p
    }

    #[test]
    fn visual_notes_are_gated_and_chased_and_return_to_the_underlying_picture() {
        use daw_core::{
            Note,
            fx::visual::{Kind, Scope},
        };
        let note = |pitch, start, length| Note { pitch, start, length, velocity: 100, release_velocity: 0, id: 0, muted: false, channel: 0 };
        let mut p = sampler(vec![note(60, 1., 3.), note(62, 2., 1.), note(62, 5., 1.)], vec!["first.png".into(), "second.mp4".into()]);
        let mut bg = p.new_track();
        bg.items.push(Item::image("background.png", 0., 4.));
        p.tracks.push(bg);
        let t = &mut p.tracks[0];
        let rack = t.fx[0].visual.as_mut().unwrap();
        rack.add_effect(Scope::Note(62), Kind::Blur);
        rack.add_effect(Scope::Group(1), Kind::Crop);
        rack.add_effect(Scope::Output, Kind::Vignette);
        rack.add_effect(Scope::Track, Kind::Glow);
        let timeline = Timeline::new(&p);
        let frame = |sec, playing| timeline.layers(&p, sec, playing, &Live::default()).remove(0);
        assert_eq!(frame(0.2, true).path, Path::new("background.png"));
        assert_eq!(frame(0.5, true).path, Path::new("first.png"));
        let sample = frame(1.25, true);
        assert_eq!(sample.path, Path::new("second.mp4"));
        assert_eq!(sample.secs, 0.25);
        assert_eq!(sample.stack.iter().map(|e| e.kind).collect::<Vec<_>>(), [Kind::Crop, Kind::Blur, Kind::Vignette, Kind::Glow]);
        assert_eq!(frame(1.25, false).path, Path::new("background.png"));
        assert_eq!(frame(1.5, true).path, Path::new("first.png"));
        assert_eq!(frame(2., true).path, Path::new("background.png"));
        assert_eq!(frame(2.75, true).path, Path::new("first.png"));
        p.tracks[0].mute = true;
        assert_eq!(timeline.layers(&p, 1., true, &Live::default())[0].path, Path::new("background.png"));
    }

    #[test]
    fn visual_sampler_respects_track_order_for_live_and_timeline_notes_and_transparent_images() {
        let dir = daw_core::scratch::path("visual-stacking");
        std::fs::create_dir_all(&dir).unwrap();
        let (upper, sampler_image, lower) = (dir.join("upper.png"), dir.join("sampler.png"), dir.join("lower.png"));
        let mut encoder = png::Encoder::new(std::fs::File::create(&upper).unwrap(), 16, 8);
        encoder.set_color(png::ColorType::Rgba);
        let row = [[255, 0, 0, 255].repeat(8), [255, 0, 0, 0].repeat(8)].concat();
        encoder.write_header().unwrap().write_image_data(&row.repeat(8)).unwrap();
        crate::demo::png(&sampler_image, 16, 8, |_, _| [0, 255, 0]).unwrap();
        crate::demo::png(&lower, 16, 8, |_, _| [0, 0, 255]).unwrap();
        let note = daw_core::Note { pitch: 60, start: 0., length: 2., velocity: 100, release_velocity: 0, id: 0, muted: false, channel: 0 };
        let mut p = sampler(vec![note], vec![sampler_image.clone()]);
        let track = p.tracks[0].id;
        let mut top = p.new_track();
        top.items.push(Item::image(&upper, 0., 2.));
        p.tracks.insert(0, top);
        let mut bottom = p.new_track();
        bottom.items.push(Item::image(&lower, 0., 4.));
        p.tracks.push(bottom);
        let mut monitor = Monitor::default();
        let midi = |velocity| daw_engine::LiveMidi { port: 0, track: track.0, message: [0x90, 60, velocity], wide_cents: 0, range: 0 };
        let frame = |p: &Project, playing, live: &Live| {
            let layers = Timeline::new(p).layers(p, 0.5, playing, live);
            let want = Want { layers, look: Look::of(p) };
            let img = decode(&mut Decoders::new(), &want, None).unwrap();
            (img.rgba[..4].to_owned(), img.rgba[48..52].to_owned())
        };
        let (red, green, blue) = (vec![255, 0, 0, 255], vec![0, 255, 0, 255], vec![0, 0, 255, 255]);
        assert_eq!(frame(&p, true, &monitor.live), (red.clone(), green.clone()));
        assert!(monitor.midi(&p, midi(100)));
        assert_eq!(frame(&p, false, &monitor.live), (red.clone(), green.clone()));
        p.video.top_covers = false;
        assert_eq!(frame(&p, true, &monitor.live), (blue.clone(), blue.clone()));
        p.video.top_covers = true;
        assert!(monitor.midi(&p, midi(0)));
        assert_eq!(frame(&p, false, &monitor.live), (red, blue.clone()));
        p.tracks[0].mute = true;
        assert_eq!(frame(&p, true, &monitor.live), (green.clone(), green));
        assert_eq!(frame(&p, false, &monitor.live), (blue.clone(), blue));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn visual_timeline_chords_light_all_pitches_and_ignore_unmapped_notes_for_output() {
        let note = |pitch, start, length| daw_core::Note { pitch, start, length, velocity: 100, release_velocity: 0, id: 0, muted: false, channel: 0 };
        let p = sampler(vec![note(60, 1., 3.), note(62, 2., 1.), note(61, 2., 3.)], vec!["red.png".into(), "blue.png".into()]);
        let id = p.tracks[0].id;
        let mut monitor = Monitor::default();
        assert!(monitor.follow(&p, 1.25, true, false));
        assert!(!monitor.follow(&p, 1.26, true, false));
        for pitch in [60, 61, 62] {
            assert!(monitor.held(id, 4, pitch));
            assert!(!monitor.held(id, 5, pitch));
        }
        assert!(monitor.last.is_none());
        assert_eq!(monitor.playing_file(id, 4, 1), Some(1));
        let layers = monitor.timeline.as_ref().unwrap().layers(&p, 1.25, true, &monitor.live);
        assert_eq!(layers[0].path, Path::new("blue.png"));
        assert!(monitor.follow(&p, 1.5, true, false));
        assert_eq!(monitor.playing_file(id, 4, 1), Some(0));
        assert!(!monitor.held(id, 4, 62));
        assert!(monitor.held(id, 4, 60));
        assert!(monitor.follow(&p, 0., true, false));
        assert!(!monitor.held(id, 4, 60));
        assert!(monitor.follow(&p, 0.5, true, false));
        assert!(monitor.follow(&p, 0.5, false, false));
        assert!(!monitor.held(id, 4, 60));
    }

    #[test]
    fn visual_midi_item_drives_the_editor_thumbnail_and_video_panel_during_playback() {
        use crate::app::{Dock, State, tick};
        use daw_core::{Note, fx::visual::SAMPLER};
        let path = daw_core::scratch::path("visual-note.png");
        crate::demo::png(&path, 160, 90, |_, _| [230, 20, 20]).unwrap();
        assert_eq!(picture_info(&path), Some((160, 90, None)));
        let mut s = State::new();
        s.settings.panels_in_windows = Some(false);
        s.settings.hide_dock = false;
        s.add_track();
        let id = s.selected.unwrap();
        s.add_instrument(id, SAMPLER);
        let slot = s.project.tracks[0].fx[0].id;
        s.project.tracks[0].fx[0].visual.as_mut().unwrap().groups[0].files.push(path.clone());
        let note = Note { pitch: 60, start: 1., length: 2., velocity: 100, release_velocity: 0, id: 0, muted: false, channel: 0 };
        s.project.tracks[0].items.push(Item::midi(0., 4., vec![note]));
        s.project.assign_item_ids();
        let (engine, mut processor) = daw_engine::Engine::offline(&s.project, 48000);
        s.engine = Some(engine);
        s.sync();
        s.dock = Dock::Fx;
        s.thumbs.get(&path);
        s.seek(1.);
        s.play_stop();
        let mut block = [0.; 512];
        processor.process(&mut block, 2);
        tick(&mut s, 0.1);
        assert!(s.playing);
        assert!(s.video.held(id, slot, 60));
        assert!(!s.video_shown());
        assert!(s.video.last.is_none());
        s.dock = Dock::Video;
        assert!(s.video_shown());
        processor.process(&mut block, 2);
        tick(&mut s, 0.2);
        assert_eq!(s.video.showing.as_ref().unwrap().0, path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while s.video.pixels.size().0 == 0 || s.thumbs.get(&path).is_none() {
            assert!(std::time::Instant::now() < deadline, "missing panel image or thumbnail");
            std::thread::sleep(std::time::Duration::from_millis(5));
            s.thumbs.poll();
        }
        let thumbs = s.thumbs.get(&path).unwrap();
        assert_eq!(thumbs.frames.len(), 1);
        assert_eq!(thumbs.frames[0].size(), (170, 96));
        assert_eq!(&thumbs.frames[0].rgba()[..4], &[230, 20, 20, 255]);
        assert_eq!(s.video.pixels.size(), (160, 90));
        assert_eq!(&s.video.pixels.rgba()[..4], &[230, 20, 20, 255]);
        s.seek(1.75);
        processor.process(&mut block, 2);
        tick(&mut s, 0.3);
        assert!(!s.video.held(id, slot, 60));
        assert!(s.video.showing.is_none());
        s.seek(0.75);
        processor.process(&mut block, 2);
        tick(&mut s, 0.4);
        assert!(s.video.held(id, slot, 60));
        s.stop();
        processor.process(&mut block, 2);
        tick(&mut s, 0.5);
        assert!(!s.video.held(id, slot, 60));
        assert!(s.video.showing.is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn live_visual_notes_respect_channel_gate_and_panic() {
        let mut p = sampler(vec![], vec!["a.png".into(), "b.png".into()]);
        let t = &mut p.tracks[0];
        let id = t.id;
        t.armed = true;
        t.input = daw_core::Input::Midi { device: None, channel: 1 };
        let mut monitor = Monitor::default();
        let midi = |message| daw_engine::LiveMidi { port: 1, track: 0, wide_cents: 0, range: 0, message };
        assert!(!monitor.midi(&p, midi([0x91, 60, 100])));
        assert!(monitor.midi(&p, midi([0x90, 60, 100])));
        assert!(monitor.midi(&p, midi([0x90, 62, 100])));
        assert!(monitor.held(id, 4, 62));
        assert!(monitor.midi(&p, midi([0x90, 62, 0])));
        assert!(monitor.held(id, 4, 60));
        assert!(!monitor.held(id, 4, 62));
        assert!(monitor.midi(&p, midi([0xb0, 123, 0])));
        assert!(!monitor.held(id, 4, 60));
        assert!(monitor.midi(&p, midi([0x90, 60, 100])));
        p.tracks[0].armed = false;
        monitor.invalidate(&p);
        assert!(!monitor.held(id, 4, 60));
    }

    #[test]
    fn visual_render_loops_the_clip_then_reveals_the_processed_background() {
        use daw_core::{
            Lane, Note, Point, Target,
            fx::visual::{Kind, Scope},
        };
        let dir = daw_core::scratch::path("video-gate");
        std::fs::create_dir_all(&dir).unwrap();
        let (blue, still, out) = (dir.join("blue.mp4"), dir.join("red.bmp"), dir.join("out.mp4"));
        clip(&blue, (160, 90), 25, [20, 40, 230]);
        crate::demo::bmp(&still, 160, 90, |_, _| [230, 20, 20]).unwrap();
        let mut p =
            sampler(vec![Note { pitch: 60, start: 1., length: 5., velocity: 100, release_velocity: 0, id: 0, muted: false, channel: 0 }], vec![blue]);
        let mut bg = p.new_track();
        bg.items.push(Item::image(&still, 0., 4.));
        let mut slot = daw_core::FxSlot::visual(false);
        slot.id = 2;
        let rack = slot.visual.as_mut().unwrap();
        rack.add_effect(Scope::Track, Kind::Invert);
        let mut lane = Lane::new(Target::Param { fx: 2, param: rack.effects[0].param(1) });
        lane.curve.insert(Point::new(0., 0.));
        lane.curve.insert(Point::new(1., 0.));
        lane.curve.insert(Point::new(3., 1.));
        bg.automation.push(lane);
        bg.fx.push(slot);
        p.tracks.push(bg);
        render(&p, &spec(160, 90, 25.), 48000, &vec![0.; 48000 * 8], &out, 0., |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert!(reddish(at(&mut f, 0.24, 80, 45)));
        assert!(bluish(at(&mut f, 2.8, 80, 45)));
        let [r, g, b] = at(&mut f, 3.6, 80, 45);
        assert!(r < 60 && g > 180 && b > 180);

        let gif = dir.join("transparent.gif");
        let spec = VideoSpec { codec: daw_core::video::VideoCodec::Gif, gif_transparency: true, ..spec(64, 64, 10.) };
        render(&p, &spec, 48000, &vec![0.; 48000], &gif, 0., |_| {}).unwrap();
        let img = Frames::open(&gif).unwrap().at_size(0.2, (64, 64)).unwrap();
        assert_eq!(img.rgba[3], 0);
        assert_eq!(img.rgba[(32 * 64 + 32) * 4 + 3], 255);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn renders_take_rpp_size_rate_and_fitting_and_fill_from_where_its_menu_says() {
        let dir = daw_core::scratch::path("daw-ui-video-fit");
        std::fs::create_dir_all(&dir).unwrap();
        let (wide, square, out) = (dir.join("wide.mp4"), dir.join("square.mp4"), dir.join("out.mp4"));
        red(&wide);
        clip(&square, (120, 90), 50, [20, 40, 230]);
        let mut p = Project::default();
        let mut t = p.new_track();
        t.items.push(Item::audio(&wide, 0.0, 2.0));
        p.tracks.push(t);
        let mut t = p.new_track();
        t.items.push(Item::audio(&square, 2.0, 2.0));
        p.tracks.push(t);
        assert_eq!(video_from(&p, 3.0, VideoFrom::Cursor), Some(((120, 90), Some(50.0))), "the picture at the edit cursor,");
        assert_eq!(video_from(&p, 9.0, VideoFrom::Cursor), None, "nothing at the cursor leaves the settings alone");
        assert_eq!(video_from(&p, 0.0, VideoFrom::Project), Some(((0, 0), Some(30.0))), "no preferred size, and the project frame rate");
        assert_eq!(video_from(&p, 0.0, VideoFrom::Timeline), Some(((160, 90), Some(50.0))), "the largest picture and the highest rate, from different videos");
        let audio = vec![0.0; 48_000 * 2 * 4];
        render(&p, &spec(128, 96, 29.97), 48_000, &audio, &out, 0.0, |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert_eq!((f.info.width, f.info.height, f.info.fps), (128, 96, daw_media::video::Rational(30000, 1001)), "explicit settings win over every video's own");
        assert!(black(at(&mut f, 1.0, 64, 4)) && reddish(at(&mut f, 1.0, 64, 48)), "a 16:9 picture letterboxed into 4:3");
        assert!(bluish(at(&mut f, 3.0, 64, 4)) && bluish(at(&mut f, 3.0, 2, 48)), "a 4:3 picture fills it");
        render(&p, &VideoSpec { keep_aspect: false, ..spec(128, 96, 25.0) }, 48_000, &audio, &out, 0.0, |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert_eq!(f.info.fps, daw_media::video::Rational(25, 1));
        assert!(reddish(at(&mut f, 1.0, 64, 4)), "stretched to fill without keep source aspect ratio");
        p.video = daw_core::video::ProjectVideo { size: Some((64, 64)), resize_output: true, ..Default::default() };
        render(&p, &spec(128, 96, 25.0), 48_000, &audio, &out, 0.0, |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert!(black(at(&mut f, 1.0, 6, 48)) && black(at(&mut f, 1.0, 64, 12)) && reddish(at(&mut f, 1.0, 64, 48)), "through a square preferred size first, it windowboxes by default");
        p.video.top_covers = false;
        let mut t = p.new_track();
        t.items.push(Item::audio(&square, 0.0, 2.0));
        p.tracks.insert(0, t);
        assert_eq!(p.picture_at(1.0, is_video).map(|(f, _)| f), Some(wide.as_path()), "lower tracks cover higher ones when the project says");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_render_shows_the_video_where_it_sits_on_the_timeline() {
        let dir = daw_core::scratch::path("daw-ui-video");
        std::fs::create_dir_all(&dir).unwrap();
        let (source, out) = (dir.join("red.mp4"), dir.join("out.mp4"));
        red(&source);
        let mut p = Project::default();
        let mut t = p.new_track();
        t.items.push(Item::audio(&source, 1.0, 2.0));
        p.tracks.push(t);
        render(&p, &spec(160, 90, 25.0), 48_000, &vec![0.0; 48_000 * 2 * 4], &out, 0.0, |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert_eq!((f.info.width, f.info.height), (160, 90));
        let mid = |f: &mut Frames, t: f64| {
            let img = f.at(t, (160, 90)).unwrap();
            let i = ((45 * 160 + 80) * 4) as usize;
            [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]]
        };
        assert!(mid(&mut f, 0.5).iter().all(|c| *c < 30));
        let [r, g, b] = mid(&mut f, 1.5);
        assert!(r > 180 && g < 70 && b < 70, "{r} {g} {b}");
        assert!(mid(&mut f, 3.5).iter().all(|c| *c < 30));
        let mut m = Monitor::default();
        m.show_now(&p, 2.0);
        assert_eq!(m.showing.as_ref().map(|(_, t)| *t), Some(1.0));
        assert_eq!(m.pixels.size(), (160, 90));
        p.video = daw_core::video::ProjectVideo { size: Some((64, 64)), resize_output: true, ..Default::default() };
        m.show_now(&p, 2.0);
        assert_eq!(m.pixels.size(), (64, 64), "the panel shows the frame at the preferred size,");
        let px = |m: &Monitor, x: u32, y: u32| {
            let (w, _) = m.pixels.size();
            let rgba = m.pixels.rgba();
            let i = ((y * w + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2]]
        };
        assert!(px(&m, 32, 4).iter().all(|c| *c < 30) && px(&m, 32, 32)[0] > 180, "letterboxed into it");
        p.video.letterbox = false;
        m.show_now(&p, 2.0);
        assert!(px(&m, 32, 4)[0] > 180, "stretched into it without letterboxing");
        p.video.resize_output = false;
        m.show_now(&p, 2.0);
        assert_eq!(m.pixels.size(), (160, 90), "its own size when nothing resizes");
        let thumbs = Thumbs::new(None);
        thumbs.prime(&source);
        assert!(thumbs.get(&source).is_some_and(|s| !s.frames.is_empty()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn images_go_straight_on_the_timeline_and_cover_lower_tracks() {
        let dir = daw_core::scratch::path("daw-ui-image");
        std::fs::create_dir_all(&dir).unwrap();
        let (image, video, out) = (dir.join("blue.bmp"), dir.join("red.mp4"), dir.join("out.mp4"));
        crate::demo::bmp(&image, 64, 36, |_, _| [20, 40, 230]).unwrap();
        red(&video);
        let mut s = crate::app::State::new();
        s.add_media(std::slice::from_ref(&image), None, 1.0);
        assert!(s.pending.is_empty(), "an image needs no loading");
        let item = &s.project.tracks[0].items[0];
        assert_eq!((item.image_path(), item.position, item.length), (Some(image.as_path()), 1.0, crate::media::IMAGE_SECS));
        let mut t = s.project.new_track();
        t.items.push(Item::audio(&video, 0.0, 4.0));
        s.project.tracks.push(t);
        render(&s.project, &spec(64, 36, 25.0), 48_000, &vec![0.0; 48_000 * 2 * 4], &out, 0.0, |_| {}).unwrap();
        let mut f = Frames::open(&out).unwrap();
        assert_eq!((f.info.width, f.info.height), (64, 36));
        let mid = |f: &mut Frames, t: f64| {
            let img = f.at(t, (64, 36)).unwrap();
            let i = ((18 * 64 + 32) * 4) as usize;
            [img.rgba[i], img.rgba[i + 1], img.rgba[i + 2]]
        };
        let [r, _, b] = mid(&mut f, 0.5);
        assert!(r > 150 && b < 80, "the video shows before the image: {r} {b}");
        let [r, _, b] = mid(&mut f, 2.0);
        assert!(b > 150 && r < 80, "the higher image covers it: {r} {b}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
