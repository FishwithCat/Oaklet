use crate::Ticket;

pub fn render_08(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_08(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_08(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
