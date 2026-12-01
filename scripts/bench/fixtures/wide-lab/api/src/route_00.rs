use crate::Ticket;

pub fn render_00(ticket: &Ticket) -> String {
    format!("{}:{}", ticket.id, ticket.title)
}

pub fn label_00(ticket: &Ticket) -> String {
    ticket.label()
}

pub fn make_00(id: u32) -> Ticket {
    Ticket::new(id, "route")
}
