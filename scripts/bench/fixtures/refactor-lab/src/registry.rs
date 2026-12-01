pub const OPEN: &str = "open_ticket";

pub fn open_ticket(id: u32) -> String {
    format!("ticket-{id}")
}

pub fn dispatch(name: &str, id: u32) -> Option<String> {
    match name {
        OPEN => Some(open_ticket(id)),
        _ => None,
    }
}
