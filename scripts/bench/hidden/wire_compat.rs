use hard_wire::{from_json, to_json, Order};

#[test]
fn serializes_the_legacy_key() {
    let order = Order::new(3, "USD");
    assert_eq!(to_json(&order), r#"{"total":3,"currency":"USD"}"#);
}

#[test]
fn accepts_the_new_key() {
    let order = from_json(r#"{"amount":3,"currency":"USD"}"#);
    assert_eq!(order.amount, 3);
}
