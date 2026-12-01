use refactor_lab::{api, billing, legacy, macros, math, model, registry, render, safety, summary};

#[test]
fn order_and_invoice_totals() {
    let order = model::Order::with_total(3);
    assert_eq!(order.total_cents(), 300);
    let invoice = model::Invoice { total: 2 };
    assert_eq!(invoice.total_cents(), 200);
}

#[test]
fn api_describes_a_sample() {
    assert_eq!(api::describe(&api::sample()), "sample");
}

#[test]
fn summary_renders_articles_and_comments() {
    let article = summary::Article { title: "Hi".into() };
    let comment = summary::Comment { body: "Yo".into() };
    assert_eq!(summary::describe_all(&[&article, &comment]), "# Hi\nYo");
    assert_eq!(summary::Draft { text: "D".into() }.render(), "D");
}

#[test]
fn billing_totals() {
    assert_eq!(billing::invoice_total(&[(100, 2), (50, 1)]), 250);
    assert_eq!(billing::discounted_total(&[(100, 1)], 10), 90);
    assert_eq!(billing::count_or_zero(" 12 "), 12);
    assert_eq!(billing::count_or_zero("x"), 0);
}

#[test]
fn rows_render_with_sign() {
    assert_eq!(
        render::render_row(&render::Row {
            label: " A ".into(),
            value: -7,
        }),
        "A: -7"
    );
}

#[test]
fn math_shapes_stay_in_range() {
    assert_eq!(math::opacity(-1.0), 0.0);
    assert_eq!(math::progress(1, 2), 0.5);
    assert_eq!(math::blend(0.0, 10.0, 2.0), 10.0);
}

#[test]
fn limits_sum() {
    assert_eq!(safety::Limits::new(1, 2).sum(), 3);
}

#[test]
fn registry_dispatches_open() {
    assert_eq!(
        registry::dispatch(registry::OPEN, 7).as_deref(),
        Some("ticket-7")
    );
    assert_eq!(registry::dispatch("nope", 7), None);
}

#[test]
fn counter_reads_through_macro() {
    assert_eq!(macros::Counter { value: 4 }.read(), 4);
}

#[test]
fn legacy_ticket_is_independent() {
    assert_eq!(legacy::Ticket::new(9).id, 9);
}
