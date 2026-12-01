use hard_ast::*;

pub fn emit_01(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_01(node: &Node) -> u32 {
    node.id
}

pub fn pair_01(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
