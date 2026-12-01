use hard_report::{print_summary, Report};

#[test]
fn report_summary() {
    let report = Report {
        title: "T".into(),
        lines: vec!["a".into()],
    };
    assert_eq!(print_summary(&report), "T|1");
}
