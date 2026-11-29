//! Named profiles: whole sets of settings measured on a machine, applied
//! as they are. Every setting a profile does not list goes back to its
//! default (and the preset to `custom`); every value goes through
//! `victory_settings`, so a value the build does not take is reported, not
//! written.

use victory_settings::{PRESET, SETTINGS};

#[derive(Debug, PartialEq)]
pub struct Profile {
    /// For the command line (`--profile steam-deck`).
    pub id: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    /// The ms a frame it was measured at, and where.
    pub measured_ms: f32,
    pub values: &'static [(&'static str, &'static str)],
}

/// Settled on in a Steam Deck simulation (4 cores / 8 threads at 3.0 GHz,
/// the GPU at 1.6 GHz, a 12 GB memory cap, 1280x720): ~13.9 fps standing
/// (72 ms), ~7-9 fps driving, peak memory 8.9 of 12 GB, no swap; more shown
/// with frame generation. Ray tracing off: 13.9 fps against 11-13 with it
/// (the night sky is black without it). `unified_memory = auto`: on a Deck
/// it engages only with the patched RADV.
pub const STEAM_DECK: Profile = Profile {
    id: "steam-deck",
    name: "Steam Deck",
    about: "the settings settled on in a Steam Deck simulation: ~13.9 fps standing, ~7-9 driving, more shown with frame generation",
    measured_ms: 72.0,
    values: &[
        ("ambient_shade", "1.0"),
        ("fullscreen", "on"),
        ("upscaler", "fsr3.1"),
        ("sharpness", "0.25"),
        ("fps_limit", "display"),
        ("vsync", "off"),
        ("display_mode", "1280x720"),
        ("perf_graph", "on"),
        ("unified_memory", "auto"),
        ("ray_tracing", "off"),
        ("frame_generation", "2x"),
        ("game_rt_quality", "low"),
        ("ambient_level", "0.50"),
        ("ambient_with_rt", "on"),
        ("present_size", "auto"),
        ("reflect_hold", "2.0"),
        ("reflect_floor_hold", "0.50"),
        ("reflect_with_rt", "on"),
        ("render_resolution", "1280x720"),
        ("render_scale", "0.75"),
        ("upscale_mode", "performance"),
        ("level_of_detail", "0.15"),
        ("game_texture_lod", "0.25"),
        ("game_mip_bias", "3.0"),
        ("game_motion_blur", "off"),
        ("game_screen_shadows", "0"),
        ("game_particle_shadows", "off"),
        ("game_tree_tessellation", "off"),
        ("game_sharpen", "off"),
        ("game_vrs", "on"),
        ("game_sun_shadows", "low"),
        ("game_local_shadows", "low"),
        ("game_grass_shadows", "low"),
        ("game_volumetric_light", "low"),
        ("game_volumetric_march", "low"),
        ("game_trees", "low"),
    ],
};

pub const PROFILES: &[&Profile] = &[&STEAM_DECK];

pub fn by_id(id: &str) -> Option<&'static Profile> {
    PROFILES
        .iter()
        .copied()
        .find(|p| p.id.eq_ignore_ascii_case(id) || p.name.eq_ignore_ascii_case(id))
}

impl Profile {
    /// What to set, in order: the preset to `custom` first (so that nothing
    /// a preset covers is set behind the profile's back), then every
    /// setting: the profile's value, or the default.
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![(PRESET, "custom".to_owned())];
        for s in SETTINGS.iter().filter(|s| s.key != PRESET) {
            let v = self
                .values
                .iter()
                .find(|(k, _)| *k == s.key)
                .map_or(s.default, |(_, v)| *v);
            out.push((s.key, v.to_owned()));
        }
        out
    }

    /// Values this build of the settings does not know or take.
    #[cfg(test)]
    pub fn unknown(&self) -> Vec<&'static str> {
        self.values
            .iter()
            .filter(|(k, v)| {
                victory_settings::find(k).is_none_or(|(_, s)| s.normalise(v).is_none())
            })
            .map(|(k, _)| *k)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_io;

    #[test]
    fn steam_deck_profile_is_written_exactly() {
        assert!(
            STEAM_DECK.unknown().is_empty(),
            "{:?}",
            STEAM_DECK.unknown()
        );
        // From a file with other values: the profile's own come out, the rest default.
        let mut st = settings_io::state("preset = performance\nhud = off\n");
        let skipped = settings_io::apply_exact(&mut st, &STEAM_DECK.pairs());
        assert!(skipped.is_empty(), "{skipped:?}");
        for (k, v) in STEAM_DECK.values {
            let (_, s) = victory_settings::find(k).unwrap();
            assert_eq!(settings_io::value(&st, k), s.normalise(v), "{k}");
        }
        assert_eq!(
            settings_io::value(&st, "hud").as_deref(),
            Some("on"),
            "unlisted: default"
        );
        assert_eq!(
            settings_io::value(&st, "level_of_detail").as_deref(),
            Some("0.15")
        );
        assert_eq!(
            settings_io::value(&st, "unified_memory").as_deref(),
            Some("auto")
        );
        assert_eq!(settings_io::value(&st, "perf_graph").as_deref(), Some("on"));
        assert_eq!(settings_io::preset_name(&st), "custom");
        // And it reads back the same.
        let again = settings_io::state(&st.text());
        assert_eq!(settings_io::changed(&again), settings_io::changed(&st));
    }

    #[test]
    fn found_by_id_or_name() {
        assert!(
            by_id("steam-deck").is_some() && by_id("Steam Deck").is_some() && by_id("x").is_none()
        );
    }
}
