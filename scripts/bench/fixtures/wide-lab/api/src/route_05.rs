use crate::Ticket;

pub fn render_05(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_05(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_05(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
