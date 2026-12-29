// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Normalize textual ID3 fields for inspection and metadata preservation.

use std::collections::BTreeMap;

use id3::{Tag, TagLike};

pub(crate) fn text_fields(tag: &Tag) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for frame in tag.frames() {
        let key = match frame.id() {
            "TIT2" => "title",
            "TPE1" => "artist",
            "TALB" => "album",
            "TPE2" => "album_artist",
            "TCOM" => "composer",
            "TPE3" => "conductor",
            "TCON" => "genre",
            "TRCK" => "track",
            "TPOS" => "disc",
            "TYER" | "TDRC" => "date",
            "TIT1" | "GRP1" => "grouping",
            "TCOP" => "copyright",
            "TPUB" => "publisher",
            "TENC" => "encoded_by",
            "TSRC" => "isrc",
            "TBPM" => "bpm",
            "TCMP" => "compilation",
            "TSOT" => "title-sort",
            "TSOP" => "artist-sort",
            "TSOA" => "album-sort",
            "TSO2" => "tso2",
            "TSOC" => "tsoc",
            _ => "",
        };
        if let Some(text) = frame.content().text_values() {
            let key = if key.is_empty() {
                frame.id().to_ascii_lowercase()
            } else {
                key.into()
            };
            let value = text.collect::<Vec<_>>().join("; ");
            if !value.is_empty() {
                fields.entry(key).or_insert(value);
            }
        }
    }
    for (key, number, total) in [
        ("track", tag.track(), tag.total_tracks()),
        ("disc", tag.disc(), tag.total_discs()),
    ] {
        if let Some(number) = number {
            let text =
                total.map_or_else(|| number.to_string(), |total| format!("{number}/{total}"));
            fields.insert(key.into(), text);
        }
    }
    if let Some(genre) = tag.genre_parsed() {
        fields.insert("genre".into(), genre.into_owned());
    }
    if let Some(date) = tag.date_recorded() {
        fields.insert("date".into(), date.to_string());
    }

    for comment in tag.comments() {
        localized(
            &mut fields,
            "comment",
            &comment.lang,
            &comment.description,
            &comment.text,
        );
    }
    for lyrics in tag.lyrics() {
        localized(
            &mut fields,
            "lyrics",
            &lyrics.lang,
            &lyrics.description,
            &lyrics.text,
        );
    }
    for text in tag.extended_texts() {
        let key = text.description.to_lowercase();
        if !key.is_empty() && !fields.contains_key(&key) {
            fields
                .entry(format!("txxx:{key}"))
                .or_insert_with(|| text.value.clone());
        }
    }
    fields
}

fn localized(
    fields: &mut BTreeMap<String, String>,
    field: &str,
    language: &str,
    description: &str,
    value: &str,
) {
    if value.is_empty() {
        return;
    }
    let language = language.to_ascii_lowercase();
    if description.is_empty() && matches!(language.as_str(), "eng" | "und" | "xxx" | "\0\0\0" | "")
    {
        // Prefer a defined English value to an undefined language.
        if language == "eng" {
            fields.insert(field.into(), value.into());
        } else {
            fields.entry(field.into()).or_insert_with(|| value.into());
        }
    } else {
        let key = if description.is_empty() {
            format!("{field}-{language}")
        } else {
            format!("{field}-{language}:{description}")
        };
        fields.entry(key).or_insert_with(|| value.into());
    }
}
