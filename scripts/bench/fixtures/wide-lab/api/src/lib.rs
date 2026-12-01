pub use wide_core::{Ledger, Line, Ticket};

pub mod ledger;
pub mod pricing;
pub mod quotes_00;
pub mod quotes_01;
pub mod quotes_02;
pub mod quotes_03;
pub mod quotes_04;
pub mod quotes_05;
pub mod quotes_06;
pub mod quotes_07;
pub mod quotes_08;
pub mod quotes_09;
pub mod route_00;
pub mod route_01;
pub mod route_02;
pub mod route_03;
pub mod route_04;
pub mod route_05;
pub mod route_06;
pub mod route_07;
pub mod route_08;
pub mod route_09;
pub mod route_10;
pub mod route_11;

pub fn sample_ticket() -> Ticket {
    Ticket::new(1, "sample")
}

pub fn describe_ticket(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn sample_line() -> Line {
    Line {
        unit_cents: 100,
        quantity: 2,
    }
}

pub fn quote_line(line: &Line) -> u32 {
    pricing::quote(line)
}

pub fn sample_ledger() -> Ledger {
    Ledger {
        lines: vec![sample_line()],
    }
}
