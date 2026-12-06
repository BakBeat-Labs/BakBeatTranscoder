// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Codec-specific profile and level semantics shared by the encoder adapter
//! and measured-output verification.
//!
//! Profile and level strings are codec-specific. In particular:
//!
//! - H.264 levels are tenths in ffprobe output (`30` means 3.0).
//! - MPEG-4 Part 2 levels are small integers (`1` means Level 1).
//! - MPEG-4 Part 2's native encoder accepts numeric profiles only; BBT
//!   translates the caller-facing name `simple` to numeric profile `0`.
//! - H.264 Baseline is emitted as Constrained Baseline by libx264.
//!
//! Downstream consumers request human-readable profiles. They do not need to
//! know FFmpeg's numeric mappings.

/// Lowercase alphanumeric token used for alias comparison.
pub(crate) fn normalize_token(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .collect()
}

fn is_mpeg4(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "mpeg4" | "mpeg4_simple_profile"
    )
}

fn is_h264(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "h264" | "avc" | "h264_avc"
    )
}

/// Compare requested and measured video profile names using explicit,
/// codec-specific aliases. H.264 "baseline" is emitted as "Constrained
/// Baseline"; MPEG-4 Part 2 "simple" is emitted as "Simple Profile".
pub(crate) fn video_profile_matches(expected: &str, actual_codec: &str, actual: &str) -> bool {
    let expected = normalize_token(expected);
    let actual = normalize_token(actual);
    if expected == actual {
        return true;
    }

    if is_h264(actual_codec) {
        let baseline = |token: &str| matches!(token, "baseline" | "constrainedbaseline");
        return baseline(&expected) && baseline(&actual);
    }
    if is_mpeg4(actual_codec) {
        let simple = |token: &str| {
            matches!(
                token,
                "simple" | "simpleprofile" | "mpeg4simpleprofile" | "0"
            )
        };
        return simple(&expected) && simple(&actual);
    }

    false
}

/// H.264 ffprobe levels are tenths of a level: 30 means 3.0, 13 means 1.3.
/// A one-digit request such as `3` means 3.0. `1b` is surfaced as 11 by
/// ffprobe for the bundled toolchain.
pub(crate) fn h264_level_value(value: &str) -> Option<i32> {
    let value = value.trim().to_ascii_lowercase().replace(' ', "");
    if value == "1b" {
        return Some(11);
    }
    if value.contains('.') {
        return value
            .parse::<f64>()
            .ok()
            .map(|level| (level * 10.0).round() as i32);
    }
    let level = value.parse::<i32>().ok()?;
    Some(if level.abs() < 10 { level * 10 } else { level })
}

/// MPEG-4 Part 2 levels are small integers (1..6), not H.264 tenths.
pub(crate) fn mpeg4_level_value(value: &str) -> Option<i32> {
    let value = value.trim();
    if value.contains('.') {
        return value.parse::<f64>().ok().map(|level| level.round() as i32);
    }
    value.parse::<i32>().ok()
}

/// Levels are maximum constraints: an output may signal a lower level than
/// requested, but never a higher one. Comparisons are codec-specific because
/// MPEG-4 Part 2 level 1 and H.264 level 1 (30 in ffprobe terms) are unrelated.
pub(crate) fn video_level_within_request(
    expected: &str,
    actual_codec: &str,
    actual: &str,
) -> Result<bool, String> {
    if is_h264(actual_codec) {
        let requested = h264_level_value(expected)
            .ok_or_else(|| format!("video level: unrecognized H.264 level request {expected:?}"))?;
        let measured = h264_level_value(actual)
            .ok_or_else(|| format!("video level: unrecognized measured H.264 level {actual:?}"))?;
        return Ok(measured <= requested);
    }
    if is_mpeg4(actual_codec) {
        let requested = mpeg4_level_value(expected).ok_or_else(|| {
            format!("video level: unrecognized MPEG-4 Part 2 level request {expected:?}")
        })?;
        let measured = mpeg4_level_value(actual).ok_or_else(|| {
            format!("video level: unrecognized measured MPEG-4 Part 2 level {actual:?}")
        })?;
        return Ok(measured <= requested);
    }

    // Unknown codec level semantics: require an exact normalized match rather
    // than guessing that two numeric representations are related.
    Ok(normalize_token(expected) == normalize_token(actual))
}

pub(crate) fn audio_profile_matches(expected_codec: &str, expected: &str, actual: &str) -> bool {
    let expected = normalize_token(expected);
    let actual = normalize_token(actual);
    if expected == actual {
        return true;
    }

    if expected_codec.eq_ignore_ascii_case("aac") {
        let canon = |token: &str| match token {
            "lc" | "aaclc" | "aaclow" | "low" => Some("lc"),
            "main" | "aacmain" => Some("main"),
            "ltp" | "aacltp" => Some("ltp"),
            "heaac" | "he" | "aache" => Some("heaac"),
            "heaacv2" | "hev2" | "aachev2" => Some("heaacv2"),
            _ => None,
        };
        return canon(&expected).is_some() && canon(&expected) == canon(&actual);
    }

    false
}

/// Translate a caller-facing video profile into the argument the active
/// encoder accepts. MPEG-4 Part 2 requires a numeric profile; its native
/// encoder rejects the string `simple`.
pub(crate) fn video_profile_argument(codec: Option<&str>, profile: &str) -> Result<String, String> {
    let codec = codec.unwrap_or_default();
    if is_mpeg4(codec) {
        let token = normalize_token(profile);
        if matches!(
            token.as_str(),
            "simple" | "simpleprofile" | "mpeg4simpleprofile" | "0"
        ) {
            return Ok("0".to_string());
        }
        if !token.is_empty() && token.chars().all(|character| character.is_ascii_digit()) {
            return Ok(token);
        }
        return Err(format!(
            "MPEG-4 Part 2 profile {profile:?} is not a known numeric profile or 'simple'"
        ));
    }

    if is_h264(codec) {
        return Ok(match normalize_token(profile).as_str() {
            "baseline" | "constrainedbaseline" => "baseline".to_string(),
            "main" => "main".to_string(),
            "high" => "high".to_string(),
            "high10" => "high10".to_string(),
            "high422" => "high422".to_string(),
            "high444" => "high444".to_string(),
            _ => profile.to_string(),
        });
    }

    Ok(profile.to_string())
}

/// Translate a requested level to the encoder's accepted representation.
/// MPEG-4 Part 2 uses integers; H.264 accepts both `3.0` and `30`.
pub(crate) fn video_level_argument(codec: Option<&str>, level: &str) -> Result<String, String> {
    let codec = codec.unwrap_or_default();
    if is_mpeg4(codec) {
        if level.contains('.') {
            let value = mpeg4_level_value(level)
                .ok_or_else(|| format!("unrecognized MPEG-4 Part 2 level {level:?}"))?;
            return Ok(value.to_string());
        }
    }
    Ok(level.trim().to_string())
}

/// Translate a caller-facing AAC profile name to the FFmpeg profile argument.
pub(crate) fn audio_profile_argument(codec: &str, profile: &str) -> Result<String, String> {
    if codec.eq_ignore_ascii_case("aac") {
        let token = normalize_token(profile);
        return match token.as_str() {
            "lc" | "aaclc" | "aaclow" | "low" => Ok("aac_low".to_string()),
            "main" | "aacmain" => Ok("aac_main".to_string()),
            "ltp" | "aacltp" => Ok("aac_ltp".to_string()),
            "heaac" | "he" | "aache" => Ok("aac_he".to_string()),
            "heaacv2" | "hev2" | "aachev2" => Ok("aac_he_v2".to_string()),
            _ => Err(format!("unknown AAC profile {profile:?}")),
        };
    }
    Ok(profile.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_baseline_normalizes_to_constrained_baseline() {
        assert!(video_profile_matches(
            "baseline",
            "h264",
            "Constrained Baseline"
        ));
        assert!(video_profile_matches(
            "constrained_baseline",
            "h264",
            "Baseline"
        ));
        assert!(!video_profile_matches("main", "h264", "High"));
    }

    #[test]
    fn mpeg4_simple_normalizes_to_simple_profile() {
        assert!(video_profile_matches("simple", "mpeg4", "Simple Profile"));
        assert!(video_profile_matches("0", "mpeg4", "Simple Profile"));
        assert!(!video_profile_matches(
            "simple",
            "mpeg4",
            "Advanced Simple Profile"
        ));
    }

    #[test]
    fn h264_levels_are_tenths_and_mpeg4_levels_are_integers() {
        assert_eq!(h264_level_value("3.0"), Some(30));
        assert_eq!(h264_level_value("30"), Some(30));
        assert_eq!(h264_level_value("3"), Some(30));
        assert_eq!(h264_level_value("1b"), Some(11));
        assert_eq!(mpeg4_level_value("1"), Some(1));
        assert_eq!(mpeg4_level_value("1.0"), Some(1));

        assert_eq!(video_level_within_request("3.0", "h264", "30"), Ok(true));
        assert_eq!(video_level_within_request("3.0", "h264", "40"), Ok(false));
        assert_eq!(video_level_within_request("1", "mpeg4", "1"), Ok(true));
        assert_eq!(video_level_within_request("1", "mpeg4", "2"), Ok(false));
    }

    #[test]
    fn mpeg4_simple_profile_argument_is_numeric() {
        assert_eq!(
            video_profile_argument(Some("mpeg4"), "simple").unwrap(),
            "0"
        );
        assert_eq!(
            video_profile_argument(Some("mpeg4_simple_profile"), "Simple Profile").unwrap(),
            "0"
        );
        assert_eq!(
            video_profile_argument(Some("h264"), "baseline").unwrap(),
            "baseline"
        );
        assert!(video_profile_argument(Some("mpeg4"), "advanced-simple").is_err());
    }

    #[test]
    fn mpeg4_level_argument_is_integral() {
        assert_eq!(video_level_argument(Some("mpeg4"), "1.0").unwrap(), "1");
        assert_eq!(video_level_argument(Some("h264"), "3.0").unwrap(), "3.0");
    }

    #[test]
    fn aac_profiles_alias_aac_low_to_lc() {
        assert!(audio_profile_matches("aac", "aac_low", "LC"));
        assert!(audio_profile_matches("aac", "AAC-LC", "LC"));
        assert!(!audio_profile_matches("aac", "HE-AAC", "LC"));
        assert_eq!(audio_profile_argument("aac", "AAC-LC").unwrap(), "aac_low");
    }
}
