//! The title's own graphics tunables, through the title's settings file.
//!
//! The title keeps its graphics settings in `settings/settings.xml` in its
//! persistent local storage: `<graphics>` and `<advancedGraphics>` sections
//! of `<name value="..." />` lines. It reads the file once, as it starts,
//! and applies it in one place, so a change takes a restart.
//!
//! Each setting of the "Game graphics" section ([`crate::SETTINGS`]) stands
//! for one or two of those fields ([`TUNABLES`]). Its value `game` leaves the
//! field as the title has it. Before the title starts, [`apply`] writes every
//! other value into the file: the field's line gets the new value, or a line
//! is added at the end of its section. The rest of the file stays byte for
//! byte as it was.
//!
//! The first time it changes the file it keeps the title's own file beside
//! it (`settings.xml.victory-orig`), and it notes what it wrote
//! (`settings.xml.victory-applied`). A field whose setting goes back to
//! `game` gets its value from that copy again (or loses the line, if the
//! title's file had none), but only while it still holds what was written:
//! a field the title changed since (from its own menu) is the title's.
//!
//! The quality levels (`Low`, `Medium`, `High`, `Ultra`) are fields the title
//! does not write to the file; whether it takes them from there is not known
//! (their settings say "experimental").

use std::path::{Path, PathBuf};

/// The section of the file a field is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Graphics,
    Advanced,
}

impl Section {
    pub fn tag(self) -> &'static str {
        match self {
            Section::Graphics => "graphics",
            Section::Advanced => "advancedGraphics",
        }
    }
}

/// How a field is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// `1.000000`.
    Float,
    /// `2`.
    Int,
    /// `true`, `false`.
    Bool,
    /// One of the names, as written here (the title's reader matches them
    /// with case).
    Names(&'static [&'static str]),
    /// `WxH`: two whole numbers, one for each of two fields.
    Size,
}

/// The title's quality levels.
pub const LEVELS: &[&str] = &["Low", "Medium", "High", "Ultra"];

/// The title's names of render scales (rendered size = full size times the
/// first number over the second); which of them the field takes is not known.
pub const SCALES: &[&str] = &[
    "Mode1o1",
    "Mode1o2",
    "Mode2o3",
    "Mode3o4",
    "Mode4o5",
    "Mode5o6",
    "Mode7o8",
    "Mode9o10",
    "Mode11o12",
    "Mode14o15",
    "Mode29o30",
];

/// One setting's fields.
#[derive(Clone, Copy, Debug)]
pub struct Tunable {
    /// The setting's switch.
    pub env: &'static str,
    pub section: Section,
    /// One field, or two for [`Form::Size`].
    pub fields: &'static [&'static str],
    pub form: Form,
}

const fn t(
    env: &'static str,
    section: Section,
    fields: &'static [&'static str],
    form: Form,
) -> Tunable {
    Tunable {
        env,
        section,
        fields,
        form,
    }
}

use Form::{Bool, Float, Int, Names, Size};
use Section::{Advanced, Graphics};

/// Every setting of the "Game graphics" section and its fields.
pub const TUNABLES: &[Tunable] = &[
    t("VICTORY_GAME_LOD_SCALE", Advanced, &["lodScale"], Float),
    t("VICTORY_GAME_GRASS_LOD", Advanced, &["grassLod"], Float),
    t(
        "VICTORY_GAME_TEXTURE_LOD",
        Advanced,
        &["texLodScale_Global"],
        Float,
    ),
    t(
        "VICTORY_GAME_DECORATION_SHIFT",
        Advanced,
        &["decorationResolutionShift"],
        Int,
    ),
    t(
        "VICTORY_GAME_SMALL_CULL",
        Advanced,
        &["smallCullThreshold"],
        Float,
    ),
    t("VICTORY_GAME_MIP_BIAS", Advanced, &["manualMipBias"], Float),
    t(
        "VICTORY_GAME_ANISOTROPIC",
        Graphics,
        &["anisotropicFiltering"],
        Int,
    ),
    t("VICTORY_GAME_MOTION_BLUR", Advanced, &["motionBlur"], Bool),
    t(
        "VICTORY_GAME_MOTION_BLUR_SCALE",
        Advanced,
        &["motionBlurScale"],
        Float,
    ),
    t(
        "VICTORY_GAME_WATER_REFLECTION_SIZE",
        Advanced,
        &["waterReflectionResX", "waterReflectionResY"],
        Size,
    ),
    t(
        "VICTORY_GAME_SSRO_SAMPLES",
        Advanced,
        &["ssroSampleCount"],
        Int,
    ),
    t(
        "VICTORY_GAME_SCREEN_SHADOWS",
        Advanced,
        &["directionalScreenSpaceShadowQuality"],
        Float,
    ),
    t(
        "VICTORY_GAME_PARTICLE_SHADOWS",
        Advanced,
        &["shadowParticleShadows"],
        Bool,
    ),
    t(
        "VICTORY_GAME_LONG_SHADOWS",
        Advanced,
        &["shadowLongShadows"],
        Bool,
    ),
    t(
        "VICTORY_GAME_TREE_TESSELLATION",
        Advanced,
        &["treeTessellationEnabled"],
        Bool,
    ),
    t("VICTORY_GAME_SHARPEN", Advanced, &["sharpenEnabled"], Bool),
    t("VICTORY_GAME_FSR_SHARPEN", Advanced, &["fsrSharpen"], Float),
    t("VICTORY_GAME_VRS", Advanced, &["vrsEnabled"], Bool),
    t(
        "VICTORY_GAME_SUN_SHADOWS",
        Graphics,
        &["directionalShadowQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_LOCAL_SHADOWS",
        Graphics,
        &["localShadowQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_GRASS_SHADOWS",
        Advanced,
        &["shadowGrassShadows"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_REFLECTIONS",
        Graphics,
        &["reflectionQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_WATER_REFLECTIONS",
        Advanced,
        &["waterReflectionQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_VOLUMETRIC_LIGHT",
        Advanced,
        &["volumetricsLightingQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_VOLUMETRIC_MARCH",
        Advanced,
        &["volumetricsRaymarchQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_TREES",
        Advanced,
        &["treeQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_RT_QUALITY",
        Advanced,
        &["bvhQuality"],
        Names(LEVELS),
    ),
    t(
        "VICTORY_GAME_RENDER_SCALE",
        Advanced,
        &["scalingMode"],
        Names(SCALES),
    ),
];

/// The switch's text that leaves the fields alone.
pub const GAME: &str = "game";

/// Text that is no value of a tunable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoValue;

impl Tunable {
    /// The fields' values for the switch's `text`, as the file writes them:
    /// `Ok(None)` for `game` (or nothing), `Err` for text that is no value.
    pub fn values(&self, text: &str) -> Result<Option<Vec<String>>, NoValue> {
        let text = text.trim();
        if text.is_empty() || text.eq_ignore_ascii_case(GAME) {
            return Ok(None);
        }
        let one = |v: Option<String>| v.map(|v| Some(vec![v])).ok_or(NoValue);
        match self.form {
            Float => one(text
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(|v| format!("{:.6}", v + 0.0))),
            Int => one(text.parse::<i64>().ok().map(|v| v.to_string())),
            Bool => one(match text.to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "yes" => Some("true".to_owned()),
                "off" | "false" | "0" | "no" => Some("false".to_owned()),
                _ => None,
            }),
            Names(names) => one(names
                .iter()
                .find(|n| n.eq_ignore_ascii_case(text))
                .map(|n| (*n).to_owned())),
            Size => {
                let (w, h) = text.split_once(['x', 'X']).ok_or(NoValue)?;
                let w: u32 = w.trim().parse().map_err(|_| NoValue)?;
                let h: u32 = h.trim().parse().map_err(|_| NoValue)?;
                Ok(Some(vec![w.to_string(), h.to_string()]))
            }
        }
    }
}

/// The file's lines, each with its line end.
fn lines(xml: &str) -> Vec<&str> {
    xml.split_inclusive('\n').collect()
}

/// The lines of `<tag>` and `</tag>`.
fn section(lines: &[&str], tag: &str) -> Option<(usize, usize)> {
    let open = lines.iter().position(|l| l.trim() == format!("<{tag}>"))?;
    let close = open
        + lines[open..]
            .iter()
            .position(|l| l.trim() == format!("</{tag}>"))?;
    Some((open, close))
}

/// Whether `line` is the element `name`.
fn is_field(line: &str, name: &str) -> bool {
    line.trim_start()
        .strip_prefix('<')
        .and_then(|rest| rest.strip_prefix(name))
        .is_some_and(|rest| rest.starts_with([' ', '/', '>', '\t']))
}

/// The line of field `name` in `section`.
fn field(lines: &[&str], section: Section, name: &str) -> Option<usize> {
    let (open, close) = self::section(lines, section.tag())?;
    (open + 1..close).find(|&i| is_field(lines[i], name))
}

/// The text of `value="..."` in `line`, and where it is.
fn value_span(line: &str) -> Option<(usize, usize)> {
    let start = line.find("value=\"")? + "value=\"".len();
    let len = line[start..].find('"')?;
    Some((start, start + len))
}

/// The value of field `name` in `section` of the file `xml`.
pub fn value_of(xml: &str, section: Section, name: &str) -> Option<String> {
    let lines = lines(xml);
    let line = lines[field(&lines, section, name)?];
    value_span(line).map(|(a, b)| line[a..b].to_owned())
}

/// The file with field `name` of `section` set to `value`: in its line, or
/// in a new line at the end of the section, indented as the line before it.
/// `None` if the file has no such section.
pub fn set_value(xml: &str, section: Section, name: &str, value: &str) -> Option<String> {
    let lines = lines(xml);
    if let Some(at) = field(&lines, section, name) {
        let line = lines[at];
        let (a, b) = value_span(line)?;
        let line = format!("{}{value}{}", &line[..a], &line[b..]);
        return Some(join(&lines, at, 1, &[&line]));
    }
    let (open, close) = self::section(&lines, section.tag())?;
    let before = lines[close - 1];
    let indent: String = if close - 1 > open {
        before
            .chars()
            .take_while(|c| c.is_whitespace() && *c != '\n' && *c != '\r')
            .collect()
    } else {
        let outer: String = lines[close]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        format!("{outer}  ")
    };
    let end = if before.ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let line = format!("{indent}<{name} value=\"{value}\" />{end}");
    Some(join(&lines, close, 0, &[&line]))
}

/// The file without field `name` of `section` (as it was if it has none).
pub fn remove_field(xml: &str, section: Section, name: &str) -> String {
    let lines = lines(xml);
    match field(&lines, section, name) {
        Some(at) => join(&lines, at, 1, &[]),
        None => xml.to_owned(),
    }
}

/// `lines` with `count` of them from `at` in place of `new`.
fn join(lines: &[&str], at: usize, count: usize, new: &[&str]) -> String {
    let mut text = String::new();
    for l in &lines[..at] {
        text.push_str(l);
    }
    for l in new {
        text.push_str(l);
    }
    for l in &lines[at + count..] {
        text.push_str(l);
    }
    text
}

/// A field as written: `section/name`.
fn key(section: Section, name: &str) -> String {
    format!("{}/{name}", section.tag())
}

/// What a rewrite did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub xml: String,
    /// The fields written and their values (`section/name`, value): the
    /// next rewrite's `written`.
    pub written: Vec<(String, String)>,
    /// `name=value` for each field set.
    pub set: Vec<String>,
    /// Fields given back the title's own value.
    pub restored: Vec<String>,
    /// Switches with text that is no value, and fields with no section.
    pub bad: Vec<String>,
}

/// The file `xml` with each of `wanted` (a tunable and its switch's text)
/// written into it. `own` is the title's own file (the kept copy; `None`
/// if there is none: nothing is restored then), `written` what the last
/// rewrite wrote.
pub fn rewrite(
    xml: &str,
    own: Option<&str>,
    written: &[(String, String)],
    wanted: &[(&Tunable, String)],
) -> Outcome {
    let mut out = Outcome {
        xml: xml.to_owned(),
        ..Outcome::default()
    };
    for (tunable, text) in wanted {
        let values = tunable.values(text).unwrap_or_else(|NoValue| {
            out.bad.push(format!("{}={text}", tunable.env));
            None
        });
        for (i, name) in tunable.fields.iter().enumerate() {
            let key = key(tunable.section, name);
            if let Some(values) = &values {
                let value = &values[i];
                match set_value(&out.xml, tunable.section, name, value) {
                    Some(xml) => {
                        out.xml = xml;
                        out.set.push(format!("{name}={value}"));
                        out.written.push((key, value.clone()));
                    }
                    None => out.bad.push(format!(
                        "{name} (no <{}> in the file)",
                        tunable.section.tag()
                    )),
                }
                continue;
            }
            let Some((_, was)) = written.iter().find(|(k, _)| *k == key) else {
                continue;
            };
            let Some(own) = own else { continue };
            if value_of(&out.xml, tunable.section, name).as_deref() != Some(was.as_str()) {
                continue; // changed since by the title: its own now
            }
            out.xml = match value_of(own, tunable.section, name) {
                Some(value) => set_value(&out.xml, tunable.section, name, &value)
                    .unwrap_or_else(|| out.xml.clone()),
                None => remove_field(&out.xml, tunable.section, name),
            };
            out.restored.push((*name).to_owned());
        }
    }
    out
}

/// The note of what was written, from its text (`section/name=value` lines).
pub fn parse_written(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

fn written_text(written: &[(String, String)]) -> String {
    written.iter().map(|(k, v)| format!("{k}={v}\n")).collect()
}

/// The title's settings file in its storage folder.
pub fn file(storage: &Path) -> PathBuf {
    storage.join("settings").join("settings.xml")
}

fn beside(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(suffix);
    file.with_file_name(name)
}

/// Writes the settings of the "Game graphics" section into the title's
/// settings file in `storage`, before the title starts; `var` gives a
/// switch's text. One line for the log: what was set and restored.
pub fn apply(storage: &Path, var: &dyn Fn(&str) -> Option<String>) -> String {
    let path = file(storage);
    let wanted: Vec<(&Tunable, String)> = TUNABLES
        .iter()
        .map(|t| (t, var(t.env).unwrap_or_else(|| GAME.to_owned())))
        .collect();
    let any = wanted
        .iter()
        .any(|(t, text)| !matches!(t.values(text), Ok(None)));
    let Ok(xml) = std::fs::read_to_string(&path) else {
        return if any {
            "the title's settings file is not there yet (first start): applied from the next start"
                .to_owned()
        } else {
            "none (all on game)".to_owned()
        };
    };
    let own_path = beside(&path, ".victory-orig");
    let note_path = beside(&path, ".victory-applied");
    let written = std::fs::read_to_string(&note_path)
        .map(|t| parse_written(&t))
        .unwrap_or_default();
    if any
        && !own_path.exists()
        && let Err(e) = std::fs::write(&own_path, &xml)
    {
        return format!("none: the title's settings file could not be kept ({e})");
    }
    let own = std::fs::read_to_string(&own_path).ok();
    let out = rewrite(&xml, own.as_deref(), &written, &wanted);
    if out.xml != xml {
        let temp = beside(&path, ".victory-new");
        if let Err(e) = std::fs::write(&temp, &out.xml).and_then(|()| std::fs::rename(&temp, &path))
        {
            return format!("none: the title's settings file could not be written ({e})");
        }
    }
    if out.written != written {
        let _ = if out.written.is_empty() {
            std::fs::remove_file(&note_path)
        } else {
            std::fs::write(&note_path, written_text(&out.written))
        };
    }
    let mut line = if out.set.is_empty() {
        "none".to_owned()
    } else {
        out.set.join(", ")
    };
    if !out.restored.is_empty() {
        line.push_str(&format!("; restored {}", out.restored.join(", ")));
    }
    if !out.bad.is_empty() {
        line.push_str(&format!("; ignored {}", out.bad.join(", ")));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>

<rage__fwSystemSettingsCollection>
  <versionMajor value="6" />
  <graphics>
    <versionMajor value="6" />
    <anisotropicFiltering value="0" />
    <graphicsQualityPreset value="0.000000" />
  </graphics>
  <advancedGraphics>
    <versionMajor value="6" />
    <grassLod value="1.000000" />
    <lodScale value="1.000000" />
    <lodScaleExtra value="3.000000" />
    <motionBlur value="true" />
    <waterReflectionResX value="512" />
    <waterReflectionResY value="256" />
  </advancedGraphics>
  <video>
    <resolutionFullscreen>
      <width value="3840" />
    </resolutionFullscreen>
  </video>
</rage__fwSystemSettingsCollection>"#;

    fn tunable(env: &str) -> &'static Tunable {
        TUNABLES.iter().find(|t| t.env == env).unwrap()
    }

    fn want(pairs: &[(&str, &str)]) -> Vec<(&'static Tunable, String)> {
        pairs
            .iter()
            .map(|(env, v)| (tunable(env), (*v).to_owned()))
            .collect()
    }

    /// The lines of `a` that are not in `b`, in order.
    fn changed<'a>(a: &'a str, b: &str) -> Vec<&'a str> {
        let b: Vec<&str> = b.lines().collect();
        a.lines().filter(|l| !b.contains(l)).collect()
    }

    #[test]
    fn values_are_written_as_the_file_writes_them() {
        let v = |env: &str, text: &str| tunable(env).values(text);
        assert_eq!(v("VICTORY_GAME_LOD_SCALE", "game"), Ok(None));
        assert_eq!(v("VICTORY_GAME_LOD_SCALE", ""), Ok(None));
        assert_eq!(
            v("VICTORY_GAME_LOD_SCALE", "0.8"),
            Ok(Some(vec!["0.800000".into()]))
        );
        assert_eq!(
            v("VICTORY_GAME_MIP_BIAS", "-0.5"),
            Ok(Some(vec!["-0.500000".into()]))
        );
        assert_eq!(v("VICTORY_GAME_LOD_SCALE", "far"), Err(NoValue));
        assert_eq!(
            v("VICTORY_GAME_ANISOTROPIC", "16"),
            Ok(Some(vec!["16".into()]))
        );
        assert_eq!(v("VICTORY_GAME_ANISOTROPIC", "1.5"), Err(NoValue));
        assert_eq!(
            v("VICTORY_GAME_MOTION_BLUR", "off"),
            Ok(Some(vec!["false".into()]))
        );
        assert_eq!(
            v("VICTORY_GAME_SUN_SHADOWS", "ultra"),
            Ok(Some(vec!["Ultra".into()]))
        );
        assert_eq!(v("VICTORY_GAME_SUN_SHADOWS", "off"), Err(NoValue));
        assert_eq!(
            v("VICTORY_GAME_RENDER_SCALE", "Mode2o3"),
            Ok(Some(vec!["Mode2o3".into()]))
        );
        assert_eq!(
            v("VICTORY_GAME_WATER_REFLECTION_SIZE", "256x128"),
            Ok(Some(vec!["256".into(), "128".into()]))
        );
        assert_eq!(v("VICTORY_GAME_WATER_REFLECTION_SIZE", "256"), Err(NoValue));
    }

    #[test]
    fn a_field_in_the_file_gets_its_new_value_in_place() {
        let out = rewrite(
            SAMPLE,
            None,
            &[],
            &want(&[("VICTORY_GAME_LOD_SCALE", "0.6")]),
        );
        assert_eq!(
            changed(&out.xml, SAMPLE),
            ["    <lodScale value=\"0.600000\" />"]
        );
        assert_eq!(out.xml.len(), SAMPLE.len());
        assert_eq!(
            out.xml.replace(
                "<lodScale value=\"0.600000\"",
                "<lodScale value=\"1.000000\""
            ),
            SAMPLE
        );
        assert_eq!(
            value_of(&out.xml, Section::Advanced, "lodScaleExtra").as_deref(),
            Some("3.000000")
        );
        assert_eq!(out.set, ["lodScale=0.600000"]);
        assert_eq!(
            out.written,
            [(
                "advancedGraphics/lodScale".to_owned(),
                "0.600000".to_owned()
            )]
        );
    }

    #[test]
    fn a_missing_field_is_added_at_the_end_of_its_own_section() {
        let out = rewrite(
            SAMPLE,
            None,
            &[],
            &want(&[
                ("VICTORY_GAME_TREES", "high"),
                ("VICTORY_GAME_SUN_SHADOWS", "Ultra"),
            ]),
        );
        let lines: Vec<&str> = out.xml.lines().collect();
        let at = |s: &str| lines.iter().position(|l| *l == s).unwrap();
        assert_eq!(
            at("    <treeQuality value=\"High\" />") + 1,
            at("  </advancedGraphics>")
        );
        assert_eq!(
            at("    <directionalShadowQuality value=\"Ultra\" />") + 1,
            at("  </graphics>")
        );
        assert_eq!(lines.len(), SAMPLE.lines().count() + 2);
        let back = remove_field(
            &remove_field(&out.xml, Section::Advanced, "treeQuality"),
            Section::Graphics,
            "directionalShadowQuality",
        );
        assert_eq!(back, SAMPLE, "everything else byte for byte");
    }

    #[test]
    fn two_fields_from_one_setting_and_crlf_files_keep_their_line_ends() {
        let crlf = SAMPLE.replace('\n', "\r\n");
        let out = rewrite(
            &crlf,
            None,
            &[],
            &want(&[
                ("VICTORY_GAME_WATER_REFLECTION_SIZE", "256x128"),
                ("VICTORY_GAME_VRS", "on"),
            ]),
        );
        assert!(out.xml.contains("    <waterReflectionResX value=\"256\" />\r\n    <waterReflectionResY value=\"128\" />\r\n"));
        assert!(
            out.xml
                .contains("    <vrsEnabled value=\"true\" />\r\n  </advancedGraphics>\r\n")
        );
        assert!(!out.xml.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn back_on_game_a_field_gets_the_titles_own_value_or_loses_its_line() {
        let wanted = want(&[
            ("VICTORY_GAME_LOD_SCALE", "0.8"),
            ("VICTORY_GAME_TREES", "low"),
            ("VICTORY_GAME_GRASS_LOD", "game"),
        ]);
        let first = rewrite(SAMPLE, Some(SAMPLE), &[], &wanted);
        assert!(first.restored.is_empty());
        let again = want(&[
            ("VICTORY_GAME_LOD_SCALE", "game"),
            ("VICTORY_GAME_TREES", "game"),
            ("VICTORY_GAME_GRASS_LOD", "game"),
        ]);
        let back = rewrite(&first.xml, Some(SAMPLE), &first.written, &again);
        assert_eq!(back.xml, SAMPLE);
        assert_eq!(back.restored, ["lodScale", "treeQuality"]);
        assert!(back.written.is_empty() && back.set.is_empty());
        // nothing more to do the time after
        assert_eq!(
            rewrite(&back.xml, Some(SAMPLE), &back.written, &again).xml,
            SAMPLE
        );
    }

    #[test]
    fn a_field_the_title_changed_since_is_left_alone() {
        let first = rewrite(
            SAMPLE,
            Some(SAMPLE),
            &[],
            &want(&[("VICTORY_GAME_MOTION_BLUR", "off")]),
        );
        let by_title = first
            .xml
            .replace("<motionBlur value=\"false\"", "<motionBlur value=\"true\"");
        let by_title = by_title.replace(
            "<lodScale value=\"1.000000\"",
            "<lodScale value=\"0.900000\"",
        );
        let back = rewrite(
            &by_title,
            Some(SAMPLE),
            &first.written,
            &want(&[("VICTORY_GAME_MOTION_BLUR", "game")]),
        );
        assert_eq!(back.xml, by_title);
        assert!(back.restored.is_empty());
        // without the kept copy nothing is restored either
        let none = rewrite(
            &first.xml,
            None,
            &first.written,
            &want(&[("VICTORY_GAME_MOTION_BLUR", "game")]),
        );
        assert_eq!(none.xml, first.xml);
    }

    #[test]
    fn bad_text_and_a_missing_section_are_named_and_change_nothing() {
        let out = rewrite(
            SAMPLE,
            None,
            &[],
            &want(&[("VICTORY_GAME_LOD_SCALE", "far")]),
        );
        assert_eq!((out.xml.as_str(), out.bad.len()), (SAMPLE, 1));
        let bare = "<a>\n  <video>\n  </video>\n</a>\n";
        let out = rewrite(bare, None, &[], &want(&[("VICTORY_GAME_LOD_SCALE", "0.8")]));
        assert_eq!(out.xml, bare);
        assert_eq!(out.bad, ["lodScale (no <advancedGraphics> in the file)"]);
    }

    #[test]
    fn the_note_of_what_was_written_reads_back() {
        let w = vec![
            (
                "advancedGraphics/lodScale".to_owned(),
                "0.800000".to_owned(),
            ),
            ("graphics/x".to_owned(), "High".to_owned()),
        ];
        assert_eq!(parse_written(&written_text(&w)), w);
    }

    #[test]
    fn every_value_the_settings_offer_is_one_the_file_takes() {
        // (Fields without a setting any more: the title reads none of them,
        // from the file or as it runs; their switches still reach the file.)
        for t in TUNABLES {
            let Some(s) = crate::SETTINGS.iter().find(|s| s.env == t.env) else {
                continue;
            };
            assert!(s.section == "Game graphics" || s.section.starts_with("Game settings (advanced)"), "{}", s.key);
            assert_eq!(s.default, GAME, "{}", s.key);
            let crate::Kind::Choice(names) = s.kind else {
                panic!("{} is no choice", s.key)
            };
            for (name, env) in names {
                let values = t
                    .values(env)
                    .unwrap_or_else(|NoValue| panic!("{}: {name}", s.key));
                assert_eq!(values.is_none(), *name == GAME, "{}: {name}", s.key);
                if let (Some(v), Form::Names(_)) = (values, t.form) {
                    assert!(v[0] != "Off", "no value turns ray tracing off");
                }
            }
            if matches!(t.form, Form::Names(_)) {
                assert!(s.help.starts_with("(experimental)"), "{}", s.key);
            }
        }
        let ours = crate::SETTINGS
            .iter()
            .filter(|s| s.section == "Game graphics")
            .count();
        assert!(ours <= TUNABLES.len());
    }

    #[test]
    fn a_run_keeps_the_titles_file_writes_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(dir.path());
        let empty = |_: &str| None;
        let lod = |v: &'static str| {
            move |name: &str| (name == "VICTORY_GAME_LOD_SCALE").then(|| v.to_owned())
        };
        assert!(apply(dir.path(), &lod("0.6")).contains("first start"));
        assert_eq!(apply(dir.path(), &empty), "none (all on game)");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, SAMPLE).unwrap();
        assert_eq!(apply(dir.path(), &empty), "none");
        assert!(
            !beside(&path, ".victory-orig").exists(),
            "nothing kept while nothing changes"
        );
        assert_eq!(apply(dir.path(), &lod("0.6")), "lodScale=0.600000");
        assert_eq!(
            std::fs::read_to_string(beside(&path, ".victory-orig")).unwrap(),
            SAMPLE
        );
        assert_eq!(
            value_of(
                &std::fs::read_to_string(&path).unwrap(),
                Section::Advanced,
                "lodScale"
            )
            .as_deref(),
            Some("0.600000")
        );
        assert_eq!(apply(dir.path(), &lod("game")), "none; restored lodScale");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SAMPLE);
        assert!(!beside(&path, ".victory-applied").exists());
    }
}
