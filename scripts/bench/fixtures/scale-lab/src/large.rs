pub struct Ledger {
    pub id: u32,
    pub amount: i64,
}

impl Ledger {
    pub fn new(id: u32, amount: i64) -> Self {
        Self { id, amount }
    }

    pub fn total(&self) -> i64 {
        self.amount
    }

    pub fn add(&mut self, delta: i64) {
        self.amount += delta;
    }
}

pub fn make_ledger() -> Ledger {
    Ledger::new(1, 42)
}

pub fn ledger_total(ledger: &Ledger) -> i64 {
    ledger.total()
}

fn step_00(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_01(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_02(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_03(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_04(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_05(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_06(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_07(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_08(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_09(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_10(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_11(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_12(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_13(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_14(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_15(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_16(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_17(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_18(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_19(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_20(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_21(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_22(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_23(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_24(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_25(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_26(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_27(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_28(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_29(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_30(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_31(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_32(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_33(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_34(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_35(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_36(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_37(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_38(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_39(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_40(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_41(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_42(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_43(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_44(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_45(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_46(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_47(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_48(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_49(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_50(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_51(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_52(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_53(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_54(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_55(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_56(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_57(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_58(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_59(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_60(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_61(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_62(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_63(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_64(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_65(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_66(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_67(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_68(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

fn step_69(ledger: &mut Ledger, reference: &Ledger) -> i64 {
    let base = reference.total();
    let id = ledger.id as i64;
    let scaled = base * 3 + id;
    let shifted = scaled.rotate_left(2);
    let masked = shifted & 0x7fff;
    let mixed = masked ^ (base << 1);
    let folded = mixed.wrapping_mul(31);
    let eased = folded / 7;
    let clipped = eased.clamp(-1000, 1000);
    let next = Ledger::new(ledger.id + 1, clipped);
    ledger.add(next.total() % 11);
    let after = ledger.total();
    (after - base) + clipped
}

pub fn run_all(ledger: &mut Ledger) -> i64 {
    let reference = Ledger::new(0, 100);
    let mut total = 0;
    total += step_00(ledger, &reference);
    total += step_01(ledger, &reference);
    total += step_02(ledger, &reference);
    total += step_03(ledger, &reference);
    total += step_04(ledger, &reference);
    total += step_05(ledger, &reference);
    total += step_06(ledger, &reference);
    total += step_07(ledger, &reference);
    total += step_08(ledger, &reference);
    total += step_09(ledger, &reference);
    total += step_10(ledger, &reference);
    total += step_11(ledger, &reference);
    total += step_12(ledger, &reference);
    total += step_13(ledger, &reference);
    total += step_14(ledger, &reference);
    total += step_15(ledger, &reference);
    total += step_16(ledger, &reference);
    total += step_17(ledger, &reference);
    total += step_18(ledger, &reference);
    total += step_19(ledger, &reference);
    total += step_20(ledger, &reference);
    total += step_21(ledger, &reference);
    total += step_22(ledger, &reference);
    total += step_23(ledger, &reference);
    total += step_24(ledger, &reference);
    total += step_25(ledger, &reference);
    total += step_26(ledger, &reference);
    total += step_27(ledger, &reference);
    total += step_28(ledger, &reference);
    total += step_29(ledger, &reference);
    total += step_30(ledger, &reference);
    total += step_31(ledger, &reference);
    total += step_32(ledger, &reference);
    total += step_33(ledger, &reference);
    total += step_34(ledger, &reference);
    total += step_35(ledger, &reference);
    total += step_36(ledger, &reference);
    total += step_37(ledger, &reference);
    total += step_38(ledger, &reference);
    total += step_39(ledger, &reference);
    total += step_40(ledger, &reference);
    total += step_41(ledger, &reference);
    total += step_42(ledger, &reference);
    total += step_43(ledger, &reference);
    total += step_44(ledger, &reference);
    total += step_45(ledger, &reference);
    total += step_46(ledger, &reference);
    total += step_47(ledger, &reference);
    total += step_48(ledger, &reference);
    total += step_49(ledger, &reference);
    total += step_50(ledger, &reference);
    total += step_51(ledger, &reference);
    total += step_52(ledger, &reference);
    total += step_53(ledger, &reference);
    total += step_54(ledger, &reference);
    total += step_55(ledger, &reference);
    total += step_56(ledger, &reference);
    total += step_57(ledger, &reference);
    total += step_58(ledger, &reference);
    total += step_59(ledger, &reference);
    total += step_60(ledger, &reference);
    total += step_61(ledger, &reference);
    total += step_62(ledger, &reference);
    total += step_63(ledger, &reference);
    total += step_64(ledger, &reference);
    total += step_65(ledger, &reference);
    total += step_66(ledger, &reference);
    total += step_67(ledger, &reference);
    total += step_68(ledger, &reference);
    total += step_69(ledger, &reference);
    total
}
