use currents_types::associations::CapturedFacetBindingV1;
#[test]
fn cur_015_3_parser_binding_addresses_correction() {
    let original = serde_json::json!({"capture":"00000000-0000-0000-0000-000000000001", "source_record":"r", "source_revision":"v1", "facet":"movement", "parse_revision":null});
    let binding: CapturedFacetBindingV1 = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(binding.parse_revision, None);
    assert_eq!(serde_json::to_value(binding).unwrap(), original);
    let mut corrected = original;
    corrected["parse_revision"] = serde_json::json!("00000000-0000-0000-0000-000000000002");
    let result = serde_json::from_value::<CapturedFacetBindingV1>(corrected.clone());
    assert!(
        result.is_ok(),
        "explicit corrected interpretation must be addressable: {result:?}"
    );
    assert_eq!(serde_json::to_value(result.unwrap()).unwrap(), corrected);
}
