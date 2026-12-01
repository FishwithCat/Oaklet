use hard_ast::*;

pub fn emit_04(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_04(node: &Node) -> u32 {
    node.id
}

pub fn pair_04(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
