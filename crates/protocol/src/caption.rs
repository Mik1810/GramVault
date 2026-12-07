//! Caption markers: discovery hints only. A marker never authorises a
//! mutation; the document bytes must be downloaded and validated.

use crate::limits::MAX_CAPTION_BYTES;
use crate::scalars::{WireId, WireInt};
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Marker {
    Bootstrap {
        vault_id: WireId,
    },
    Data {
        vault_id: WireId,
        operation_id: WireId,
        blob_id: WireId,
    },
    /// One part of a file in parts (#87), 1 to 999: the document named
    /// `<name>.001` and so on.
    DataPart {
        vault_id: WireId,
        operation_id: WireId,
        blob_id: WireId,
        part: WireInt,
    },
    Event {
        vault_id: WireId,
        operation_id: WireId,
        seq: WireInt,
    },
    CheckpointPart {
        vault_id: WireId,
        checkpoint_id: WireId,
        part: WireInt,
    },
    Checkpoint {
        vault_id: WireId,
        checkpoint_id: WireId,
    },
}

/// Classification of an arbitrary Telegram caption.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caption {
    /// Not a GramVault document: never imported or deleted automatically.
    External,
    Marker(Marker),
    /// Starts with `GV` + digits but is not a v1 marker of the exact grammar:
    /// kept in diagnostics, no catalog mutation.
    InvalidMarker,
    /// `GV<n>` with n != 1: possibly a newer client.
    UnknownVersion,
}

impl Marker {
    pub fn vault_id(&self) -> WireId {
        match *self {
            Self::Bootstrap { vault_id }
            | Self::Data { vault_id, .. }
            | Self::DataPart { vault_id, .. }
            | Self::Event { vault_id, .. }
            | Self::CheckpointPart { vault_id, .. }
            | Self::Checkpoint { vault_id, .. } => vault_id,
        }
    }

    /// The caption of this document: `GV1 …`, or `GV2 …` in an encrypted
    /// archive (#90).
    pub fn caption(self, encrypted: bool) -> String {
        if encrypted {
            MarkerV2::Document(self).to_string()
        } else {
            self.to_string()
        }
    }
}

/// A caption as an archive reads it (#90): see [`Caption::for_archive`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArchiveCaption {
    Caption(Caption),
    /// A key document of an encrypted archive.
    Key {
        vault_id: WireId,
        key_id: WireId,
    },
}

impl fmt::Display for Marker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bootstrap { vault_id } => write!(f, "GV1 BOOTSTRAP vault={vault_id}"),
            Self::Data {
                vault_id,
                operation_id,
                blob_id,
            } => write!(
                f,
                "GV1 DATA vault={vault_id} op={operation_id} blob={blob_id}"
            ),
            Self::DataPart {
                vault_id,
                operation_id,
                blob_id,
                part,
            } => write!(
                f,
                "GV1 DATA vault={vault_id} op={operation_id} blob={blob_id} part={}",
                part.get()
            ),
            Self::Event {
                vault_id,
                operation_id,
                seq,
            } => write!(
                f,
                "GV1 EVENT vault={vault_id} op={operation_id} seq={}",
                seq.get()
            ),
            Self::CheckpointPart {
                vault_id,
                checkpoint_id,
                part,
            } => write!(
                f,
                "GV1 CHECKPOINT_PART vault={vault_id} cp={checkpoint_id} part={}",
                part.get()
            ),
            Self::Checkpoint {
                vault_id,
                checkpoint_id,
            } => write!(f, "GV1 CHECKPOINT vault={vault_id} cp={checkpoint_id}"),
        }
    }
}

fn canonical_u63(text: &str) -> Option<WireInt> {
    let value: u64 = text.parse().ok()?;
    (value.to_string() == text).then_some(())?;
    WireInt::new(value)
}

struct Fields<'a>(std::str::Split<'a, char>);

impl<'a> Fields<'a> {
    fn value(&mut self, key: &str) -> Option<&'a str> {
        self.0.next()?.strip_prefix(key)?.strip_prefix('=')
    }

    fn id(&mut self, key: &str) -> Option<WireId> {
        WireId::parse(self.value(key)?)
    }

    fn int(&mut self, key: &str) -> Option<WireInt> {
        canonical_u63(self.value(key)?)
    }

    fn end<T>(mut self, value: T) -> Option<T> {
        self.0.next().is_none().then_some(value)
    }
}

/// A protocol v2 marker (#90): the kinds of v1, written `GV2`, plus the
/// key document of an encrypted archive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkerV2 {
    Document(Marker),
    Key { vault_id: WireId, key_id: WireId },
}

impl MarkerV2 {
    pub fn vault_id(&self) -> WireId {
        match self {
            Self::Document(marker) => marker.vault_id(),
            Self::Key { vault_id, .. } => *vault_id,
        }
    }
}

impl fmt::Display for MarkerV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The v1 grammar with another version: "GV1 …" becomes "GV2 …".
            Self::Document(marker) => write!(f, "GV2{}", &marker.to_string()[3..]),
            Self::Key { vault_id, key_id } => write!(f, "GV2 KEY vault={vault_id} key={key_id}"),
        }
    }
}

impl Caption {
    /// A caption read by an archive of protocol 1, or of protocol 2 when
    /// `encrypted` (#90). In an encrypted archive a `GV2` document reads as
    /// its marker and a key document as [`ArchiveCaption::Key`]; a `GV1`
    /// marker, or a `GV2` one that does not parse, is invalid there.
    pub fn for_archive(text: &str, encrypted: bool) -> ArchiveCaption {
        if !encrypted {
            return ArchiveCaption::Caption(Self::classify(text));
        }
        ArchiveCaption::Caption(match Self::classify(text) {
            Self::UnknownVersion if text.starts_with("GV2 ") => match Self::classify_v2(text) {
                Some(MarkerV2::Document(marker)) => Self::Marker(marker),
                Some(MarkerV2::Key { vault_id, key_id }) => {
                    return ArchiveCaption::Key { vault_id, key_id };
                }
                None => Self::InvalidMarker,
            },
            Self::Marker(_) => Self::InvalidMarker,
            other => other,
        })
    }

    /// A marker of protocol v2, for readers that open encrypted archives
    /// (#90). [`Caption::classify`] keeps reporting these captions as an
    /// unknown version, as readers that predate v2 do.
    pub fn classify_v2(text: &str) -> Option<MarkerV2> {
        let rest = text.strip_prefix("GV2 ")?;
        if text.len() > MAX_CAPTION_BYTES {
            return None;
        }
        if let Some(fields) = rest.strip_prefix("KEY ") {
            let mut fields = Fields(fields.split(' '));
            let marker = MarkerV2::Key {
                vault_id: fields.id("vault")?,
                key_id: fields.id("key")?,
            };
            return fields.end(marker);
        }
        parse_v1(rest).map(MarkerV2::Document)
    }

    pub fn classify(text: &str) -> Self {
        let Some(rest) = text.strip_prefix("GV") else {
            return Self::External;
        };
        let version_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if version_len == 0 || !rest[version_len..].starts_with(' ') {
            return Self::External;
        }
        if &rest[..version_len] != "1" {
            return Self::UnknownVersion;
        }
        if text.len() > MAX_CAPTION_BYTES {
            return Self::InvalidMarker;
        }
        match parse_v1(&rest[version_len + 1..]) {
            Some(marker) => Self::Marker(marker),
            None => Self::InvalidMarker,
        }
    }
}

fn parse_v1(text: &str) -> Option<Marker> {
    let mut words = text.split(' ');
    let kind = words.next()?;
    let mut fields = Fields(words);
    let marker = match kind {
        "BOOTSTRAP" => Marker::Bootstrap {
            vault_id: fields.id("vault")?,
        },
        "DATA" => {
            let (vault_id, operation_id, blob_id) =
                (fields.id("vault")?, fields.id("op")?, fields.id("blob")?);
            // Optional part number, 1 to 999, for a file in parts (#87).
            let mut rest = fields.0.clone();
            match rest.next() {
                None => Marker::Data {
                    vault_id,
                    operation_id,
                    blob_id,
                },
                Some(_) => Marker::DataPart {
                    vault_id,
                    operation_id,
                    blob_id,
                    part: fields.int("part").filter(|part| {
                        (1..=crate::limits::MAX_BLOB_PARTS as u64).contains(&part.get())
                    })?,
                },
            }
        }
        "EVENT" => Marker::Event {
            vault_id: fields.id("vault")?,
            operation_id: fields.id("op")?,
            seq: fields.int("seq").filter(|seq| seq.get() > 0)?,
        },
        "CHECKPOINT_PART" => Marker::CheckpointPart {
            vault_id: fields.id("vault")?,
            checkpoint_id: fields.id("cp")?,
            part: fields.int("part")?,
        },
        "CHECKPOINT" => Marker::Checkpoint {
            vault_id: fields.id("vault")?,
            checkpoint_id: fields.id("cp")?,
        },
        _ => return None,
    };
    fields.end(marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "11111111-1111-4111-8111-111111111111";
    const O: &str = "44444444-4444-4444-8444-444444444444";

    fn id(text: &str) -> WireId {
        WireId::parse(text).unwrap()
    }

    #[test]
    fn every_marker_round_trips_through_its_exact_text() {
        let markers = [
            Marker::Bootstrap { vault_id: id(V) },
            Marker::Data {
                vault_id: id(V),
                operation_id: id(O),
                blob_id: id("88888888-8888-4888-8888-888888888888"),
            },
            Marker::DataPart {
                vault_id: id(V),
                operation_id: id(O),
                blob_id: id("88888888-8888-4888-8888-888888888888"),
                part: WireInt::new(999).unwrap(),
            },
            Marker::Event {
                vault_id: id(V),
                operation_id: id(O),
                seq: WireInt::new(42).unwrap(),
            },
            Marker::CheckpointPart {
                vault_id: id(V),
                checkpoint_id: id(O),
                part: WireInt::ZERO,
            },
            Marker::Checkpoint {
                vault_id: id(V),
                checkpoint_id: id(O),
            },
        ];
        for marker in markers {
            let text = marker.to_string();
            assert_eq!(Caption::classify(&text), Caption::Marker(marker), "{text}");
            assert_eq!(marker.vault_id(), id(V));
        }
        assert_eq!(
            Marker::Event {
                vault_id: id(V),
                operation_id: id(O),
                seq: WireInt::ONE
            }
            .to_string(),
            format!("GV1 EVENT vault={V} op={O} seq=1")
        );
    }

    #[test]
    fn non_canonical_markers_are_invalid_not_external() {
        for text in [
            "GV1 BOOTSTRAP vault=AAAAAAAA-1111-4111-8111-111111111111".to_owned(),
            format!("GV1 BOOTSTRAP vault={V} "),
            format!("GV1 BOOTSTRAP  vault={V}"),
            format!("GV1 BOOTSTRAP vault={V} extra=1"),
            format!("GV1 EVENT vault={V} op={O} seq=0"),
            format!("GV1 EVENT vault={V} op={O} seq=01"),
            format!("GV1 EVENT vault={V} seq=1 op={O}"),
            format!("GV1 EVENT vault={V} op={O} seq=9223372036854775808"),
            format!("GV1 CHECKPOINT_PART vault={V} cp={O} part=-1"),
            format!("GV1 DATA vault={V} op={O} blob={O} part=0"),
            format!("GV1 DATA vault={V} op={O} blob={O} part=1000"),
            format!("GV1 DATA vault={V} op={O} blob={O} part=01"),
            format!("GV1 DATA vault={V} op={O} blob={O} part=1 extra=1"),
            format!("GV1 DATA vault={V} op={O} blob={O} index=1"),
            format!("GV1 BOOTSTRAP vault={V}\nsecond line"),
            "GV1 UNKNOWN vault=x".to_owned(),
            "GV1 ".to_owned(),
        ] {
            assert_eq!(Caption::classify(&text), Caption::InvalidMarker, "{text:?}");
        }
    }

    #[test]
    fn foreign_and_future_captions() {
        for text in [
            "",
            "holiday.jpg",
            "GV",
            "GVX BOOTSTRAP",
            "GV1",
            "gv1 BOOTSTRAP",
        ] {
            assert_eq!(Caption::classify(text), Caption::External, "{text:?}");
        }
        assert_eq!(
            Caption::classify(&format!("GV2 BOOTSTRAP vault={V}")),
            Caption::UnknownVersion
        );
    }

    /// Protocol v2 (#90): every v1 kind as `GV2`, plus `KEY`. `classify`
    /// keeps calling them an unknown version; v1 and v2 never mix.
    #[test]
    fn v2_markers_round_trip_and_stay_unknown_to_v1_readers() {
        let blob = id("88888888-8888-4888-8888-888888888888");
        let markers = [
            MarkerV2::Document(Marker::Bootstrap { vault_id: id(V) }),
            MarkerV2::Key {
                vault_id: id(V),
                key_id: id(O),
            },
            MarkerV2::Document(Marker::Data {
                vault_id: id(V),
                operation_id: id(O),
                blob_id: blob,
            }),
            MarkerV2::Document(Marker::DataPart {
                vault_id: id(V),
                operation_id: id(O),
                blob_id: blob,
                part: WireInt::new(3).unwrap(),
            }),
            MarkerV2::Document(Marker::Event {
                vault_id: id(V),
                operation_id: id(O),
                seq: WireInt::new(7).unwrap(),
            }),
        ];
        for marker in markers {
            let text = marker.to_string();
            assert!(text.starts_with("GV2 "), "{text}");
            assert_eq!(Caption::classify_v2(&text), Some(marker), "{text}");
            assert_eq!(Caption::classify(&text), Caption::UnknownVersion, "{text}");
            assert_eq!(marker.vault_id(), id(V));
        }
        assert_eq!(
            Caption::classify_v2(&format!("GV2 KEY vault={V} key={O}")).map(|m| m.to_string()),
            Some(format!("GV2 KEY vault={V} key={O}"))
        );
        for text in [
            format!("GV1 BOOTSTRAP vault={V}"),
            format!("GV2 KEY vault={V}"),
            format!("GV2 KEY vault={V} key={O} extra=1"),
            format!("GV1 KEY vault={V} key={O}"),
            format!("GV3 BOOTSTRAP vault={V}"),
        ] {
            assert_eq!(Caption::classify_v2(&text), None, "{text}");
        }
        // A key marker is never a v1 marker.
        assert_eq!(
            Caption::classify(&format!("GV1 KEY vault={V} key={O}")),
            Caption::InvalidMarker
        );
    }

    #[test]
    fn each_archive_reads_its_own_protocol_and_writes_its_captions() {
        let event = Marker::Event {
            vault_id: id(V),
            operation_id: id(O),
            seq: WireInt::new(7).unwrap(),
        };
        assert_eq!(event.caption(false), event.to_string());
        assert!(event.caption(true).starts_with("GV2 EVENT "));
        let read = Caption::for_archive;
        // A protocol 1 archive: as before.
        assert_eq!(
            read(&event.caption(false), false),
            ArchiveCaption::Caption(Caption::Marker(event))
        );
        assert_eq!(
            read(&event.caption(true), false),
            ArchiveCaption::Caption(Caption::UnknownVersion)
        );
        // An encrypted archive reads GV2, and only GV2.
        assert_eq!(
            read(&event.caption(true), true),
            ArchiveCaption::Caption(Caption::Marker(event))
        );
        assert_eq!(
            read(&event.caption(false), true),
            ArchiveCaption::Caption(Caption::InvalidMarker)
        );
        assert_eq!(
            read(&format!("GV2 KEY vault={V} key={O}"), true),
            ArchiveCaption::Key {
                vault_id: id(V),
                key_id: id(O)
            }
        );
        for (text, seen) in [
            ("GV2 EVENT vault=x".to_owned(), Caption::InvalidMarker),
            (format!("GV3 BOOTSTRAP vault={V}"), Caption::UnknownVersion),
            ("holiday photo".to_owned(), Caption::External),
        ] {
            assert_eq!(read(&text, true), ArchiveCaption::Caption(seen), "{text}");
        }
    }
}
