use regex_syntax::hir::{Class, ClassBytesRange, HirKind, UnicodeClassRange};
use regex_syntax::Parser;

#[test]
fn preserves_unicode_range_and_byte_range_behavior() {
    let parsed = Parser::new().parse("[α-γ]").unwrap();
    let HirKind::Class(Class::Unicode(class)) = parsed.kind() else {
        panic!("expected a Unicode character class");
    };
    let range = UnicodeClassRange::new('α', 'γ');
    assert_eq!(class.ranges(), &[range]);
    assert!(format!("{range:?}").starts_with("ClassUnicodeRange"));
    assert_eq!(ClassBytesRange::new(b'a', b'z').end(), b'z');
}
