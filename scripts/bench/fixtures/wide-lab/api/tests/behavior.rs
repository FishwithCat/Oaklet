use wide_api::{describe_ticket, quote_line, sample_ledger, sample_line, sample_ticket};

#[test]
fn ticket_round_trip() {
    assert_eq!(describe_ticket(&sample_ticket()), "#1 sample");
}

#[test]
fn pricing_round_trip() {
    assert_eq!(quote_line(&sample_line()), 200);
    assert_eq!(sample_ledger().balance(), 200);
}
