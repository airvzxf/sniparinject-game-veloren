//! `src/settings.yml` describes every message of the pinned game version: an
//! unknown id would take the rest of the data with it.

use common_net::msg::{ClientGeneral, PingMsg, ServerGeneral};
use serde::{
    Deserialize, Deserializer,
    de::{self, Visitor, value::Error},
    forward_to_deserialize_any,
};
use sniparinject::{Settings, Value, validate_settings};
use sniparinject_game_veloren::packet::{
    CLOSE_STREAM, HANDSHAKE, OPEN_STREAM, SHUTDOWN, from_message, to_message,
};

/// A deserializer that only learns the names of the variants of an enum.
struct Variants(&'static [&'static str]);

impl<'de> Deserializer<'de> for &mut Variants {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Error> {
        Err(de::Error::custom("not an enum"))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        variants: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, Error> {
        self.0 = variants;
        Err(de::Error::custom("only the names"))
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

fn variants<'de, T: Deserialize<'de>>() -> &'static [&'static str] {
    let mut variants = Variants(&[]);
    let _ = T::deserialize(&mut variants);
    variants.0
}

fn settings() -> Settings {
    Settings::load(concat!(env!("CARGO_MANIFEST_DIR"), "/src/settings.yml")).unwrap()
}

/// The title of an action, if it reads a length of four bytes.
fn title(settings: &Settings, side: &str, id: u16) -> Option<String> {
    let actions = settings
        .section("Game")?
        .as_map()
        .get_str(side)?
        .as_map()
        .get_str("actions")?
        .as_map();
    let action = actions.get(&Value::Int(id.into()))?.as_map();
    let option = |name| action.get_str(name).map(Value::py_str);
    assert_eq!(
        option("variable_length").as_deref(),
        Some("True"),
        "0x{id:04x}"
    );
    assert_eq!(option("length_size").as_deref(), Some("4"), "0x{id:04x}");
    option("title")
}

#[test]
fn are_valid() {
    validate_settings(settings().root()).unwrap();
}

#[test]
fn describe_every_message() {
    let settings = settings();
    let general = ["General", "CharacterScreen", "InGame", "Terrain"];
    for (side, enum_variants) in [
        ("node", variants::<ClientGeneral>()),
        ("host", variants::<ServerGeneral>()),
    ] {
        assert!(!enum_variants.is_empty());
        for (stream, name) in [0, 3, 4, 5].into_iter().zip(general) {
            for (variant, title_name) in (0..).zip(enum_variants) {
                assert_eq!(
                    title(&settings, side, stream << 8 | variant),
                    Some(format!("{name} {title_name}")),
                );
            }
        }
        for (variant, title_name) in (0..).zip(variants::<PingMsg>()) {
            assert_eq!(
                title(&settings, side, 0x0100 | variant),
                Some(format!("Ping {title_name}")),
            );
        }
        for id in [0x0200, HANDSHAKE, OPEN_STREAM, CLOSE_STREAM, SHUTDOWN] {
            assert!(title(&settings, side, id).is_some(), "{side} 0x{id:04x}");
        }
    }
}

#[test]
fn turns_messages_into_packets_and_back() {
    // `ChatMsg`, variant 22 of the client, in the in-game stream.
    let message = to_message(false, 0x0416, b"body").unwrap();
    assert_eq!(&message.data[..], b"\x16\0\0\0body");
    assert_eq!(from_message(&message).unwrap(), b"\x16\x04\x0a\0\0\0body");

    // The register stream keeps the whole message.
    let message = to_message(true, 0x0200, b"\x05\0\0\0").unwrap();
    assert_eq!(
        from_message(&message).unwrap(),
        b"\0\x02\x0a\0\0\0\x05\0\0\0"
    );

    assert!(to_message(true, HANDSHAKE, b"").is_none());
    let too_big = to_message(true, 0x0000, b"").map(|mut message| {
        message.data = b"\0\x01\0\0".to_vec().into();
        message
    });
    assert!(from_message(&too_big.unwrap()).is_err());
}
