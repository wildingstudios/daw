//! Video inserts use the track's FX slot and parameter lanes. Pixels never enter the audio graph.
use super::{Param, Unit, p};
use crate::{Lane, Target};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

pub const SAMPLER: &str = "Visual Sampler";
pub const VIDEO_FX: &str = "Video FX";

const fn percent(name: &'static str, lo: f32, hi: f32, value: f32) -> Param {
    p(name, lo, hi, value, Unit::Percent, false)
}
const fn amount(value: f32) -> Param {
    percent("Amount", 0., 1., value)
}
const fn count(name: &'static str, lo: f32, hi: f32, value: f32) -> Param {
    p(name, lo, hi, value, Unit::Count, false)
}

macro_rules! catalog {
    ($($id:ident => $label:literal, [$($param:expr),+]);+ $(;)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
        pub enum Kind { $($id),+ }
        impl Kind {
            pub const ALL: &'static [Self] = &[$(Self::$id),+];
            pub fn name(self) -> &'static str { match self { $(Self::$id => $label),+ } }
            pub fn params(self) -> &'static [Param] {
                match self { $(Self::$id => {
                    const PARAMS: &[Param] = &[
                        p("Enabled", 0., 1., 1., Unit::Switch, false),
                        percent("Mix", 0., 1., 1.), $($param),+
                    ];
                    PARAMS
                }),+ }
            }
        }
    }
}

catalog! {
    Crop => "Crop", [percent("Left", 0., 0.99, 0.05), percent("Right", 0., 0.99, 0.05), percent("Top", 0., 0.99, 0.05), percent("Bottom", 0., 0.99, 0.05)];
    PanZoom => "Pan & zoom", [percent("Zoom", 0.1, 4., 1.2), percent("Pan X", -1., 1., 0.), percent("Pan Y", -1., 1., 0.)];
    Opacity => "Opacity", [percent("Opacity", 0., 1., 0.6)];
    Rotate => "Rotate", [p("Degrees", -180., 180., 18., Unit::Plain, false)];
    Mirror => "Mirror", [p("Axis", 0., 180., 0., Unit::Plain, false)];
    Kaleidoscope => "Kaleidoscope", [count("Slices", 3., 20., 8.)];
    Grade => "Colour grade", [p("Exposure (EV)", -4., 4., 0.4, Unit::Plain, false), percent("Warmth", -1., 1., 0.14), percent("Tint", -1., 1., 0.), percent("Saturation", 0., 2.5, 1.1), percent("Contrast", 0., 2.5, 1.05)];
    Balance => "Colour balance", [percent("Red", -1., 1., 0.12), percent("Green", -1., 1., 0.), percent("Blue", -1., 1., -0.12)];
    Hue => "Hue shift", [p("Degrees", -180., 180., 50., Unit::Plain, false)];
    Saturation => "Saturation", [percent("Level", 0., 3., 1.6)];
    Contrast => "Contrast", [percent("Level", 0., 2.4, 1.4)];
    Brightness => "Brightness", [percent("Level", 0., 2.2, 1.3)];
    Monochrome => "Monochrome", [amount(1.)];
    Invert => "Invert", [amount(1.)];
    Sepia => "Sepia", [amount(0.85)];
    Posterise => "Posterise", [count("Levels", 2., 16., 5.)];
    Threshold => "Threshold", [amount(0.41)];
    Blur => "Blur", [count("Radius", 0., 32., 4.)];
    Glow => "Glow", [count("Radius", 1., 48., 10.)];
    Vignette => "Vignette", [amount(0.55)];
    Split => "RGB split", [count("Offset", 0., 80., 10.)];
    Pixelate => "Pixelate", [count("Size", 1., 96., 8.)];
    Scanlines => "Scanlines", [count("Spacing", 2., 36., 6.)];
    Grain => "Film grain", [amount(0.45)];
    Wave => "Wave warp", [count("Depth", 0., 100., 16.)];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Scope {
    Group(u32),
    Note(u8),
    Output,
    Track,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Effect {
    pub id: u32,
    pub scope: Scope,
    pub kind: Kind,
    pub values: Vec<f32>,
}

impl Effect {
    pub fn param(&self, index: usize) -> u32 {
        self.id.saturating_mul(16).saturating_add(index as u32)
    }
    pub fn get(&self, index: usize) -> f32 {
        let p = &self.kind.params()[index];
        let v = self.values.get(index).copied().filter(|v| v.is_finite()).unwrap_or(p.default);
        clamp(p, v)
    }

    pub fn evaluate(&self, slot: u32, lanes: &[Lane], secs: f64) -> Process {
        let mut values = [0.; 8];
        for (i, p) in self.kind.params().iter().enumerate() {
            let target = Target::Param { fx: slot, param: self.param(i) };
            let v = lanes.iter().find(|l| l.target == target).and_then(|l| l.value_in(secs, (p.min as f64, p.max as f64)));
            values[i] = v.filter(|v| v.is_finite()).map_or_else(|| self.get(i), |v| clamp(p, v as f32));
        }
        Process { kind: self.kind, values }
    }
}

fn clamp(p: &Param, v: f32) -> f32 {
    let v = v.clamp(p.min, p.max);
    if matches!(p.unit, Unit::Count | Unit::Switch) { v.round() } else { v }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Process {
    pub kind: Kind,
    pub values: [f32; 8],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Order {
    #[default]
    RoundRobin,
    Shuffle,
    Random,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Group {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub position: [u16; 2],
    pub notes: Vec<u8>,
    pub files: Vec<PathBuf>,
    #[serde(default)]
    pub order: Order,
    #[serde(default)]
    pub per_note: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Rack {
    pub sampler: bool,
    #[serde(default)]
    pub groups: Vec<Group>,
    #[serde(default)]
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub next_id: u32,
}

impl Rack {
    pub fn new(sampler: bool) -> Self {
        let mut rack = Rack { sampler, groups: vec![], effects: vec![], next_id: 1 };
        if sampler {
            rack.add_group();
            rack.groups[0].notes.push(60);
        }
        rack
    }

    fn id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }
    pub fn add_group(&mut self) -> u32 {
        let id = self.id();
        let position = (0..=self.groups.len().min(197))
            .map(|n| [(n % 3) as u16 * 162, (n / 3) as u16 * 122])
            .find(|&[x, y]| self.groups.iter().all(|g| g.position[0].abs_diff(x) >= 150 || g.position[1].abs_diff(y) >= 112))
            .unwrap_or([0, 0]);
        self.groups.push(Group {
            id,
            name: format!("Group {}", self.groups.len() + 1),
            position,
            notes: vec![],
            files: vec![],
            order: Order::RoundRobin,
            per_note: false,
        });
        id
    }
    pub fn assign(&mut self, pitch: u8, group: Option<u32>) {
        if pitch > 127 || group.is_some_and(|id| !self.groups.iter().any(|g| g.id == id)) {
            return;
        }
        for g in &mut self.groups {
            g.notes.retain(|&n| n != pitch);
            if group == Some(g.id) {
                g.notes.push(pitch);
                g.notes.sort_unstable();
            }
        }
    }
    pub fn add_effect(&mut self, scope: Scope, kind: Kind) -> u32 {
        let id = self.id();
        self.effects.push(Effect { id, kind, scope, values: kind.params().iter().map(|p| p.default).collect() });
        id
    }

    pub fn parameter(&self, param: u32) -> Option<(&Effect, usize, Param)> {
        let e = self.effects.iter().find(|e| e.id == param / 16)?;
        let i = (param % 16) as usize;
        Some((e, i, *e.kind.params().get(i)?))
    }

    pub fn label(&self, e: &Effect, i: usize) -> String {
        let target = match e.scope {
            Scope::Track => "Track".into(),
            Scope::Output => "Output".into(),
            Scope::Note(n) => crate::note_name(n),
            Scope::Group(id) => self.groups.iter().find(|g| g.id == id).map(|g| g.name.clone()).unwrap_or_default(),
        };
        format!("{target} · {} #{} · {}", e.kind.name(), e.id, e.kind.params()[i].name)
    }

    pub fn valid(&self) -> bool {
        let mut ids = std::collections::HashSet::new();
        let mut pitches = std::collections::HashSet::new();
        let id = |n| n > 0 && n < self.next_id && self.next_id < u32::MAX / 16;
        self.next_id > 0
            && self.next_id < u32::MAX / 16
            && (self.sampler || self.groups.is_empty())
            && self.groups.iter().all(|g| {
                id(g.id) && ids.insert(g.id) && g.position.iter().all(|&x| x <= 8000) && g.notes.iter().all(|n| *n < 128 && pitches.insert(n))
            })
            && self.effects.iter().all(|e| {
                id(e.id)
                    && ids.insert(e.id)
                    && match e.scope {
                        Scope::Track => true,
                        Scope::Group(g) => self.groups.iter().any(|x| x.id == g),
                        Scope::Note(n) => self.sampler && n < 128,
                        Scope::Output => self.sampler,
                    }
                    && e.values.len() == e.kind.params().len()
                    && e.values.iter().all(|v| v.is_finite())
            })
    }
}

#[derive(Default)]
pub struct Cycles(HashMap<(u32, Option<u8>), (usize, u32)>);

impl Cycles {
    pub fn trigger(&mut self, rack: &Rack, pitch: u8) -> Option<(u32, usize)> {
        let g = rack.groups.iter().find(|g| g.notes.contains(&pitch) && !g.files.is_empty())?;
        let key = (g.id, g.per_note.then_some(pitch));
        let (previous, seed) = self.0.entry(key).or_insert((usize::MAX, g.id.wrapping_mul(22695477) ^ key.1.unwrap_or(0) as u32));
        *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let count = g.files.len();
        let next = match g.order {
            Order::RoundRobin => previous.wrapping_add(1) % count,
            Order::Shuffle if count > 1 && *previous < count => {
                let i = ((*seed as u64 * (count - 1) as u64) >> 32) as usize;
                i + usize::from(i >= *previous)
            }
            _ => ((*seed as u64 * count as u64) >> 32) as usize,
        };
        *previous = next;
        Some((g.id, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_and_cycles_are_per_group_or_note() {
        let mut rack = Rack::new(true);
        rack.groups[0].files = vec!["one.png".into(), "two.mp4".into()];
        rack.assign(62, Some(1));
        let mut cycles = Cycles::default();
        assert_eq!(cycles.trigger(&rack, 61), None);
        assert_eq!(cycles.trigger(&rack, 60), Some((1, 0)));
        assert_eq!(cycles.trigger(&rack, 62), Some((1, 1)));
        rack.groups[0].per_note = true;
        assert_eq!(cycles.trigger(&rack, 60), Some((1, 0)));
        assert_eq!(cycles.trigger(&rack, 62), Some((1, 0)));
        rack.groups[0].order = Order::Shuffle;
        assert_eq!(cycles.trigger(&rack, 60), Some((1, 1)));
        let next = rack.add_group();
        rack.assign(60, Some(next));
        assert_eq!(rack.groups[0].notes, [62]);
        assert_eq!(cycles.trigger(&rack, 60), None);
        rack.groups[1].files.push("solo.png".into());
        assert_eq!(cycles.trigger(&rack, 60), Some((next, 0)));
        assert_eq!(cycles.trigger(&rack, 60), Some((next, 0)));
        assert!(rack.valid());
        rack.groups[0].notes.push(60);
        assert!(!rack.valid());
    }

    #[test]
    fn video_parameters_keep_their_lane_after_reordering_and_saving() {
        let mut rack = Rack::new(false);
        rack.add_effect(Scope::Track, Kind::PanZoom);
        rack.add_effect(Scope::Track, Kind::Grade);
        let param = rack.effects[0].param(2);
        let mut lane = Lane::new(Target::Param { fx: 12, param });
        lane.curve.insert(crate::Point::new(0., 1.));
        lane.curve.insert(crate::Point::new(1., 3.));
        rack.effects.reverse();
        let restored: Rack = serde_json::from_str(&serde_json::to_string(&rack).unwrap()).unwrap();
        let (e, i, _) = restored.parameter(param).unwrap();
        assert_eq!(e.evaluate(12, std::slice::from_ref(&lane), 0.5).values[i], 2.);
        lane.off = true;
        assert_eq!(e.evaluate(12, &[lane], 0.5).values[i], 1.2);
    }
}
