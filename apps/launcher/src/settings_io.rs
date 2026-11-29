//! settings.cfg through `victory_settings`: the same parser, presets and
//! rules the runtime and its in-game menu use. Nothing here lists settings
//! of its own: new settings and presets show up by themselves.

use std::path::Path;
use victory_settings::{PRESET, SETTINGS, State, find};

/// The file's text, or the runtime's first text (every default as a comment).
pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| victory_settings::default_text())
}

pub fn write(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// The file as the runtime would take it, environment left out (the
/// launcher decides what the file says).
pub fn state(text: &str) -> State {
    State::new(text, &|_| None).0
}

/// `pairs` set in order (a preset first sets everything it covers, as in
/// the in-game menu). Keys this build of the settings does not know are
/// passed over and named.
pub fn apply(state: &mut State, pairs: &[(&str, String)]) -> Vec<String> {
    let mut skipped = Vec::new();
    for (key, value) in pairs {
        match find(key) {
            Some((i, _)) => {
                if let Err(e) = state.change(i, value) {
                    skipped.push(format!("{key} = {value} ({e:?})"));
                }
            }
            None => skipped.push(format!("{key} (not a setting of this build)")),
        }
    }
    skipped
}

/// Like [`apply`], and then every pair also as a line of its own in the
/// file (a whole profile): a value that came from the file's earlier preset
/// is otherwise only in memory, and lost when the preset turns `custom`.
/// Values are checked by each setting's own rules first.
pub fn apply_exact(state: &mut State, pairs: &[(&str, String)]) -> Vec<String> {
    let skipped = apply(state, pairs);
    let mut file = victory_settings::File::parse(&state.text());
    for (key, value) in pairs {
        if let Some((_, s)) = find(key)
            && let Some(v) = s.normalise(value)
        {
            file.set(s.key, &v);
        }
    }
    *state = self::state(&file.text());
    skipped
}

/// Settings whose value is not the default: (key, value).
pub fn changed(state: &State) -> Vec<(&'static str, String)> {
    SETTINGS
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let v = state.value(i);
            let default = s
                .normalise(s.default)
                .unwrap_or_else(|| s.default.to_owned());
            (v != default).then_some((s.key, v))
        })
        .collect()
}

/// The value of `key` now.
pub fn value(state: &State, key: &str) -> Option<String> {
    find(key).map(|(i, _)| state.value(i))
}

pub fn preset_name(state: &State) -> String {
    value(state, PRESET).unwrap_or_else(|| "custom".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_then_overrides() {
        let mut st = state("");
        let skipped = apply(
            &mut st,
            &[
                ("preset", "performance".into()),
                ("unified_memory", "off".into()),
                ("not_a_key", "1".into()),
            ],
        );
        assert_eq!(skipped.len(), 1);
        assert_eq!(value(&st, "render_scale").as_deref(), Some("0.75"));
        assert_eq!(value(&st, "unified_memory").as_deref(), Some("off"));
        assert_eq!(preset_name(&st), "performance");
        // A covered setting set to another value: the preset turns custom.
        apply(&mut st, &[("level_of_detail", "0.30".into())]);
        assert_eq!(preset_name(&st), "custom");
        // And the file says it all, read back the same.
        let again = state(&st.text());
        assert_eq!(value(&again, "level_of_detail").as_deref(), Some("0.30"));
        assert_eq!(value(&again, "render_scale").as_deref(), Some("0.75"));
        assert!(changed(&again).iter().any(|(k, _)| *k == "level_of_detail"));
    }
}
