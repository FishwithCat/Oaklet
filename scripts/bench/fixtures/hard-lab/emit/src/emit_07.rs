use hard_ast::*;

pub fn emit_07(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_07(node: &Node) -> u32 {
    node.id
}

pub fn pair_07(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
