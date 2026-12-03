pub struct Ledger {
    pub label: &'static str,
    pub weight: i64,
}

pub fn other_total() -> i64 {
    let ledger = Ledger { label: "other", weight: 7 };
    ledger.weight
}
