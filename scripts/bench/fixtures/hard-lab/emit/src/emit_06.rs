use hard_ast::*;

pub fn emit_06(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_06(node: &Node) -> u32 {
    node.id
}

pub fn pair_06(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
