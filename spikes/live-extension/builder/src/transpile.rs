use std::path::Path;

use oxc::allocator::Allocator;
use oxc::codegen::Codegen;
use oxc::diagnostics::OxcDiagnostic;
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::SourceType;
use oxc::transformer::{TransformOptions, Transformer};

use crate::Problem;

/// Removes the types. Only syntax errors are reported: `check` finds the rest.
pub fn transpile(source: &str) -> Result<String, Vec<Problem>> {
    let problems = |errors: Vec<OxcDiagnostic>| -> Vec<Problem> {
        errors
            .into_iter()
            .map(|error| {
                let offset = error.labels.first().map_or(0, |label| label.offset());
                crate::problem(source, offset as usize, 0, error.to_string())
            })
            .collect()
    };

    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(problems(parsed.diagnostics.into_iter().collect()));
    }
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().with_enum_eval(true).build(&program);
    if !semantic.diagnostics.is_empty() {
        return Err(problems(semantic.diagnostics.into_iter().collect()));
    }
    let transformed = Transformer::new(
        &allocator,
        Path::new("extension.ts"),
        &TransformOptions::default(),
    )
    .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    if !transformed.diagnostics.is_empty() {
        return Err(problems(transformed.diagnostics.into_iter().collect()));
    }
    Ok(Codegen::new().build(&program).code)
}
