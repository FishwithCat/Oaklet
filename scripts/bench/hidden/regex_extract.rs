use regex_syntax::Parser;

#[test]
fn preserves_normalized_unicode_property_aliases() {
    assert_eq!(
        Parser::new().parse(r"\p{Is_Gr-eek}").unwrap(),
        Parser::new().parse(r"\p{Greek}").unwrap(),
    );
    assert_eq!(
        Parser::new()
            .parse(r"\p{General_Category=Uppercase_Letter}")
            .unwrap(),
        Parser::new().parse(r"\p{Lu}").unwrap(),
    );
    assert!(Parser::new().parse(r"\p{Unknown_Property}").is_err());
}
