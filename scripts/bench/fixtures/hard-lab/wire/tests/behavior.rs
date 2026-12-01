use hard_wire::{to_json, Order};

#[test]
fn wire_shape_stays() {
    let order = Order::new(3, "USD");
    assert_eq!(to_json(&order), r#"{"total":3,"currency":"USD"}"#);
    let decoded = hard_wire::from_json(r#"{"total":3,"currency":"USD"}"#);
    assert_eq!(decoded.total_value(), 3);
}
