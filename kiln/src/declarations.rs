//! Check const writes on the Luau syntax tree, before erasing const for Vortex.
use full_moon::{
    ast::{
        self,
        luau::{ConstAssignment, ConstFunction},
    },
    node::Node,
    tokenizer::TokenReference,
    visitors::Visitor,
};
use luaux::CompileError;
use std::collections::HashMap;

pub fn check(source: &str) -> Result<Vec<usize>, CompileError> {
    let parsed = full_moon::parse_fallible(source, full_moon::LuaVersion::luau());
    if let Some(e) = parsed.errors().first() {
        return Err(CompileError {
            offset: e.range().0.bytes(),
            length: 1,
            message: e.error_message().into_owned(),
            help: None,
        });
    }
    let mut checker = Checker::default();
    checker.visit_ast(parsed.ast());
    match checker.error {
        Some(e) => Err(e),
        None => Ok(checker.keywords),
    }
}

#[derive(Default)]
struct Checker {
    scopes: Vec<HashMap<String, bool>>,
    // Loop variables and parameters only enter scope in their own body.
    parameters: HashMap<usize, Vec<String>>,
    repeat_blocks: Vec<usize>,
    keywords: Vec<usize>,
    error: Option<CompileError>,
}

impl Checker {
    fn bind(&mut self, name: &TokenReference, constant: bool) {
        self.scopes
            .last_mut()
            .unwrap()
            .insert(name.token().to_string(), constant);
    }

    fn parameter(&mut self, block: &ast::Block, name: String) {
        if let Some(pos) = block.start_position() {
            self.parameters.entry(pos.bytes()).or_default().push(name);
        }
    }

    fn assign(&mut self, name: &TokenReference) {
        let key = name.token().to_string();
        if self.error.is_none() && self.scopes.iter().rev().find_map(|s| s.get(&key)) == Some(&true)
        {
            self.error = Some(CompileError {
                offset: name.token().start_position().bytes(),
                length: key.len(),
                message: format!("cannot reassign const '{key}'"),
                help: Some("Declare it with 'let' if it needs to change.".into()),
            });
        }
    }
}

impl Visitor for Checker {
    fn visit_block(&mut self, block: &ast::Block) {
        let mut scope = HashMap::new();
        if let Some(names) = block
            .start_position()
            .and_then(|p| self.parameters.remove(&p.bytes()))
        {
            for name in names {
                scope.insert(name, false);
            }
        }
        self.scopes.push(scope);
    }

    fn visit_block_end(&mut self, _: &ast::Block) {
        if self.repeat_blocks.last() != Some(&self.scopes.len()) {
            self.scopes.pop();
        }
    }

    // The until condition belongs to the body scope.
    fn visit_repeat(&mut self, _: &ast::Repeat) {
        self.repeat_blocks.push(self.scopes.len() + 1);
    }

    fn visit_repeat_end(&mut self, _: &ast::Repeat) {
        self.repeat_blocks.pop();
        self.scopes.pop();
    }

    fn visit_function_body(&mut self, node: &ast::FunctionBody) {
        for param in node.parameters() {
            if let ast::Parameter::Name(name) = param {
                self.parameter(node.block(), name.token().to_string());
            }
        }
    }

    fn visit_numeric_for(&mut self, node: &ast::NumericFor) {
        self.parameter(node.block(), node.index_variable().token().to_string());
    }

    fn visit_generic_for(&mut self, node: &ast::GenericFor) {
        for name in node.names() {
            self.parameter(node.block(), name.token().to_string());
        }
    }

    // A declaration's initializer sees the previous binding.
    fn visit_local_assignment_end(&mut self, node: &ast::LocalAssignment) {
        for name in node.names() {
            self.bind(name, false);
        }
    }

    fn visit_const_assignment_end(&mut self, node: &ConstAssignment) {
        self.keywords
            .push(node.const_token().token().start_position().bytes());
        for name in node.names() {
            self.bind(name, true);
        }
    }

    fn visit_local_function(&mut self, node: &ast::LocalFunction) {
        self.bind(node.name(), false);
    }

    fn visit_const_function(&mut self, node: &ConstFunction) {
        self.keywords
            .push(node.const_token().token().start_position().bytes());
        self.bind(node.name(), true);
    }

    fn visit_assignment(&mut self, node: &ast::Assignment) {
        for var in node.variables() {
            if let ast::Var::Name(name) = var {
                self.assign(name);
            }
        }
    }

    fn visit_compound_assignment(&mut self, node: &ast::CompoundAssignment) {
        if let ast::Var::Name(name) = node.lhs() {
            self.assign(name);
        }
    }

    fn visit_function_declaration(&mut self, node: &ast::FunctionDeclaration) {
        if node.name().method_name().is_some() {
            self.parameter(node.body().block(), "self".into());
        } else if node.name().names().len() == 1 {
            self.assign(node.name().names().iter().next().unwrap());
        }
    }
}
