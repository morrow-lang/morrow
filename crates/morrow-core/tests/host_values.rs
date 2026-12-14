use morrow_core::{HostValue, MapKey, json::JsonWriter};
use std::fmt::Write as _;

#[test]
fn canonical_maps_match_last_write_for_arbitrary_orders_and_duplicate_runs() {
    use std::collections::BTreeMap;

    for n in [0, 1, 3, 17, 128, 4096] {
        let entries: Vec<_> = (0_i64..n)
            .rev()
            .map(|i| {
                let k = (i * 13) % 79;
                let key = if i % 2 == 0 {
                    MapKey::Int(k)
                } else {
                    MapKey::String(k.to_string())
                };
                (key, HostValue::Int(i))
            })
            .collect();
        let oracle: BTreeMap<_, _> = entries.iter().cloned().collect();
        assert_eq!(
            HostValue::map_from_entries(entries),
            HostValue::Map(oracle.into_iter().collect())
        );
    }
}

#[test]
fn quotes_control_bytes_between_utf8_runs() {
    let mut actual = String::from("prefix ");
    let mut expected = String::from("prefix \"");
    let mut input = String::new();
    for b in 0_u8..=127 {
        input.push_str("é🤖");
        input.push(char::from(b));
        expected.push_str("é🤖");
        match b {
            8 => expected.push_str("\\b"),
            9 => expected.push_str("\\t"),
            10 => expected.push_str("\\n"),
            12 => expected.push_str("\\f"),
            13 => expected.push_str("\\r"),
            0..=31 => write!(expected, "\\u{b:04x}").unwrap(),
            b'"' => expected.push_str("\\\""),
            b'\\' => expected.push_str("\\\\"),
            _ => expected.push(char::from(b)),
        }
    }
    expected.push('"');
    JsonWriter::write_quoted(&mut actual, &input);
    assert_eq!(actual, expected);
}
