use super::*;
use daw_core::{
    FxSlot, Track, TrackId,
    fx::visual::{Cycles, Process, Rack, Scope},
};
use daw_engine::LiveMidi;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layer {
    pub path: PathBuf,
    pub secs: f64,
    pub sampler: bool,
    pub stack: Vec<Process>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Voice {
    track: TrackId,
    slot: u32,
    pitch: u8,
    sample: Option<(u32, usize)>,
}

struct Span {
    voice: Voice,
    start: f64,
    end: f64,
    through: f64,
}

struct Held {
    voice: Voice,
    key: LiveMidi,
    start: Instant,
}

#[derive(Default)]
pub(super) struct Live {
    held: Vec<Held>,
    cycles: HashMap<(TrackId, u32), Cycles>,
}

fn active(chain: &[FxSlot]) -> impl Iterator<Item = (&FxSlot, &Rack)> {
    fn collect<'a>(chain: &'a [FxSlot], out: &mut Vec<(&'a FxSlot, &'a Rack)>) {
        for s in chain.iter().filter(|s| !s.offline && !s.bypass && s.wet > 0.) {
            if let Some(r) = &s.visual {
                out.push((s, r.as_ref()));
            }
            if let Some(c) = &s.container {
                collect(&c.fx, out);
            }
        }
    }
    let mut out = Vec::new();
    collect(chain, &mut out);
    out.into_iter()
}

fn receives(t: &Track, m: LiveMidi) -> bool {
    m.track == t.id.0 || m.track == 0 && t.armed && t.input.hears_midi(m.port, m.message[0])
}

impl Monitor {
    pub fn live_video(&self) -> bool {
        self.live.held.iter().any(|h| h.voice.sample.is_some())
            && self.last.as_ref().is_some_and(|want| want.layers.iter().any(|l| l.sampler && is_video(&l.path)))
    }

    pub fn clear_notes(&mut self) {
        self.live = Live::default();
        if let Some(timeline) = &mut self.timeline {
            timeline.lit.clear();
        }
    }
    pub fn invalidate(&mut self, project: &Project) {
        self.timeline = None;
        self.live.held.retain(|h| {
            project.track(h.voice.track).is_some_and(|t| {
                receives(t, h.key)
                    && !t.fx_bypass
                    && active(&t.fx).any(|(s, r)| {
                        s.id == h.voice.slot
                            && r.sampler
                            && h.voice.sample.is_none_or(|(group, file)| {
                                r.groups.iter().any(|g| g.id == group && g.notes.contains(&h.voice.pitch) && file < g.files.len())
                            })
                    })
            })
        });
    }
    pub fn held(&self, track: TrackId, slot: u32, pitch: u8) -> bool {
        let matches = |v: &Voice| (v.track, v.slot, v.pitch) == (track, slot, pitch);
        self.live.held.iter().any(|h| matches(&h.voice)) || self.timeline.as_ref().is_some_and(|t| t.lit.iter().any(matches))
    }
    pub fn playing_file(&self, track: TrackId, slot: u32, group: u32) -> Option<usize> {
        let live = self.live.held.iter().rev().map(|h| &h.voice);
        let notes = self.timeline.iter().flat_map(|t| &t.lit);
        let (id, file) = live.chain(notes).filter(|v| (v.track, v.slot) == (track, slot)).find_map(|v| v.sample)?;
        (id == group).then_some(file)
    }
    pub fn midi(&mut self, project: &Project, m: LiveMidi) -> bool {
        let [status, pitch, velocity] = m.message;
        let all = status & 0xf0 == 0xb0 && matches!(pitch, 120 | 123);
        if !all && !matches!(status & 0xf0, 0x80 | 0x90) {
            return false;
        }
        let before = self.live.held.len();
        self.live
            .held
            .retain(|h| h.key.port != m.port || h.key.track != m.track || h.key.message[0] & 15 != status & 15 || (!all && h.voice.pitch != pitch));
        let mut changed = before != self.live.held.len();
        if status & 0xf0 == 0x90 && velocity > 0 {
            for t in project.tracks.iter().filter(|t| !t.fx_bypass && receives(t, m)) {
                for (s, r) in active(&t.fx).filter(|(_, r)| r.sampler) {
                    let sample = self.live.cycles.entry((t.id, s.id)).or_default().trigger(r, pitch);
                    let voice = Voice { track: t.id, slot: s.id, pitch, sample };
                    self.live.held.push(Held { voice, key: m, start: Instant::now() });
                    changed = true;
                }
            }
        }
        changed
    }
}

#[derive(Default)]
pub(super) struct Timeline {
    spans: HashMap<TrackId, Vec<Span>>,
    lit: Vec<Voice>,
}

fn sounding(spans: &[Span], secs: f64) -> impl Iterator<Item = &Span> {
    let end = spans.partition_point(|h| h.start <= secs);
    spans[..end].iter().rev().take_while(move |h| h.through > secs).filter(move |h| h.end > secs)
}

impl Timeline {
    pub fn new(p: &Project) -> Self {
        let mut result = Self::default();
        let mut shown = None;
        for (i, t) in p.tracks.iter().enumerate().filter(|(_, t)| !t.fx_bypass) {
            let samplers: Vec<_> = active(&t.fx).filter(|(_, r)| r.sampler).collect();
            if samplers.is_empty() || !shown.get_or_insert_with(|| p.shows_video())[i] {
                continue;
            }
            let mut notes = Vec::new();
            for h in t.heard(p.auto_crossfade) {
                let i = h.item.as_ref();
                if i.notes().is_none() {
                    continue;
                }
                let clock = i.note_clock(&p.tempo);
                for n in i.played_notes(&p.tempo).iter().filter(|n| !n.muted && i.midi_channel.plays(n.channel)) {
                    let start = clock.secs(n.start).max(i.position);
                    let end = clock.secs(n.start + n.length).min(i.end());
                    if end > start {
                        notes.push((start, end, n.pitch))
                    }
                }
            }
            notes.sort_by(|a, b| a.0.total_cmp(&b.0));
            let spans = result.spans.entry(t.id).or_default();
            let mut through = 0.0_f64;
            let mut counters: HashMap<u32, Cycles> = HashMap::new();
            for (start, end, pitch) in notes {
                for &(slot, rack) in &samplers {
                    let cycle = counters.entry(slot.id).or_default();
                    through = through.max(end);
                    let voice = Voice { track: t.id, slot: slot.id, pitch, sample: cycle.trigger(rack, pitch) };
                    spans.push(Span { voice, start, end, through });
                }
            }
        }
        result
    }

    pub(super) fn sync_keys(&mut self, secs: f64, playing: bool) -> bool {
        if !playing {
            let changed = !self.lit.is_empty();
            self.lit.clear();
            return changed;
        }
        let voices = || self.spans.values().flat_map(|spans| sounding(spans, secs)).map(|h| h.voice);
        if self.lit.iter().copied().eq(voices()) {
            return false;
        }
        self.lit.clear();
        self.lit.extend(voices());
        true
    }

    pub fn layers(&self, p: &Project, secs: f64, playing: bool, live: &Live) -> Vec<Layer> {
        let shown = p.shows_video();
        let mut layers = Vec::new();
        let mut seen = Vec::new();
        for index in 0..p.tracks.len() {
            let i = if p.video.top_covers { index } else { p.tracks.len() - 1 - index };
            if !shown[i] {
                continue;
            }
            let t = &p.tracks[i];
            seen.clear();
            let mut push = |v: Voice, age: f64| {
                if !seen.contains(&v.slot)
                    && let Some(layer) = sample(t, v, age, secs)
                {
                    seen.push(v.slot);
                    layers.push(layer);
                }
            };
            for h in live.held.iter().rev().filter(|h| h.voice.track == t.id) {
                push(h.voice, h.start.elapsed().as_secs_f64());
            }
            if playing && let Some(spans) = self.spans.get(&t.id) {
                for h in sounding(spans, secs) {
                    push(h.voice, secs - h.start);
                }
            }
            if let Some((path, time)) = daw_core::project::picture_on(t, secs, &is_video) {
                let mut stack = Vec::new();
                track_fx(t, secs, &mut stack);
                layers.push(Layer { path: path.into(), secs: time, sampler: false, stack });
            }
        }
        layers
    }
}

fn append(stack: &mut Vec<Process>, t: &Track, s: &FxSlot, r: &Rack, scope: Scope, secs: f64) {
    for e in r.effects.iter().filter(|e| e.scope == scope) {
        let mut fx = e.evaluate(s.id, &t.automation, secs);
        fx.values[1] *= s.wet.clamp(0., 1.);
        if fx.values[0] >= 0.5 && fx.values[1] > 0. {
            stack.push(fx)
        }
    }
}

fn track_fx(t: &Track, secs: f64, stack: &mut Vec<Process>) {
    if !t.fx_bypass {
        for (s, r) in active(&t.fx) {
            append(stack, t, s, r, Scope::Track, secs);
        }
    }
}

fn sample(t: &Track, v: Voice, age: f64, secs: f64) -> Option<Layer> {
    let (group, file) = v.sample?;
    let (s, r) = active(&t.fx).find(|(s, _)| s.id == v.slot)?;
    let path = r.groups.iter().find(|g| g.id == group)?.files.get(file)?.clone();
    let mut stack = Vec::new();
    for scope in [Scope::Group(group), Scope::Note(v.pitch), Scope::Output] {
        append(&mut stack, t, s, r, scope, secs);
    }
    track_fx(t, secs, &mut stack);
    Some(Layer { secs: if daw_media::is_image(&path) { 0. } else { age }, path, sampler: true, stack })
}
