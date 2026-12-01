#[test]
fn supplementary_character_sorts_before_bmp_private_use_character() {
    let input = r#"{"\uE000":2,"\uD800\uDC00":1}"#;
    let value: serde_json::Value = serde_json::from_str(input).unwrap();
    let actual = serde_jcs::to_vec(&value).unwrap();
    let expected: &[u8] = b"{\"\xF0\x90\x80\x80\":1,\"\xEE\x80\x80\":2}";

    assert_eq!(
        actual, expected,
        "keys must be ordered by UTF-16 code units, not Unicode code points"
    );
}
