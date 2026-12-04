use regex_syntax::{ast, hir, Parser};

#[test]
fn prints_hir_with_the_new_signature_and_ast_with_the_existing_signature() {
    let pattern = r"(?i:ab)[0-9]+";
    let hir = Parser::new().parse(pattern).unwrap();
    let mut rendered = String::new();
    hir::print::Printer::new()
        .print(&mut rendered, &hir)
        .unwrap();
    assert_eq!(hir, Parser::new().parse(&rendered).unwrap());
    assert_eq!(hir.to_string(), rendered);

    let ast = ast::parse::Parser::new().parse(pattern).unwrap();
    let mut rendered = String::new();
    ast::print::Printer::new()
        .print(&ast, &mut rendered)
        .unwrap();
    assert_eq!(rendered, pattern);
}
