use hard_ast::Node as AstNode;

pub fn check_02(node: &AstNode) -> bool {
    node.id > 2
}

pub fn same_02(a: &AstNode, b: &AstNode) -> bool {
    a.id == b.id
}
