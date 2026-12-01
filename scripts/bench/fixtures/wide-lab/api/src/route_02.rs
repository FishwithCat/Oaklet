use crate::Ticket;

pub fn render_02(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_02(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_02(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
