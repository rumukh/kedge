//! One run of the type checker.

use std::{
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use sepulkit_extension_messages::{Built, Problem};
use tsrs_ast::{
    Diagnostic, Kind, Node, SourceFile, generated::is_identifier, utilities_2::is_part_of_type_node,
};
use tsrs_compiler::{
    Context, EmitOnly, EmitOptions, ProgramOptions,
    diagnosticwriter::write_flattened_diagnostic_message,
};
use tsrs_core::{
    CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate,
    tspath::ComparePathsOptions,
};
use tsrs_vfs::{bundled, vfstest};

use crate::{TYPES, hints};

const TYPES_PATH: &str = "/sepulkit.d.ts";
const SOURCE_PATH: &str = "/extension.ts";

/// The checker goes very deep. This is what its own command line reserves. Only the part that's used
/// takes up memory.
const STACK: usize = 512 << 20;

/// More than this doesn't help anyone. Most of them come from the first ones.
const MOST_PROBLEMS: usize = 30;

/// "This comparison appears to be unintentional because the types have no overlap."
const NO_OVERLAP: i32 = 2367;

/// Checks one file and turns it into JavaScript.
pub fn build(source: &str) -> Built {
    thread::scope(|scope| {
        thread::Builder::new()
            .name("type check".into())
            .stack_size(STACK)
            .spawn_scoped(scope, || build_here(source))
            .expect("the thread starts")
            .join()
            .expect("the type checker doesn't panic")
    })
}

fn build_here(source: &str) -> Built {
    let files = vfstest::from_map([(TYPES_PATH, TYPES), (SOURCE_PATH, source)], true);
    let host = tsrs_compiler::new_compiler_host(
        "/",
        Arc::new(bundled::wrap_fs(files)),
        &bundled::lib_path(),
        None,
        None,
        None,
    );
    let command_line = tsrs_tsoptions::new_parsed_command_line(
        P::new(options()),
        vec![TYPES_PATH.into(), SOURCE_PATH.into()],
        Vec::new(),
        ComparePathsOptions {
            use_case_sensitive_file_names: true,
            current_directory: "/".into(),
        },
    );
    let ctx = Context::background();
    let options = ProgramOptions::new(P::new(command_line), host);
    let program = tsrs_compiler::new_program(&ctx, options).expect("nothing cancels it");
    let diagnostics = tsrs_compiler::get_diagnostics_of_any_program(
        &ctx,
        program,
        None,
        false,
        &mut |ctx, file| program.get_bind_diagnostics(ctx, file),
        &mut |ctx, file| program.get_semantic_diagnostics(ctx, file),
    );
    let file = program.get_source_file(SOURCE_PATH);
    // TypeScript goes on believing what an `assert` has found out. So after a click, it takes the next
    // one about the same state for a mistake. If it is one, the test finds it.
    let is_no_mistake = |diagnostic: &P<Diagnostic>| {
        diagnostic.code() == NO_OVERLAP
            && file.is_some_and(|file| is_in_assert(file, diagnostic.pos().unwrap_or(0)))
    };
    let mut problems: Vec<Problem> = diagnostics
        .into_iter()
        .filter(|diagnostic| !is_no_mistake(diagnostic))
        .map(|diagnostic| describe(source, diagnostic))
        .collect();
    if let Some(file) = file {
        find_missing(source, file, &mut problems);
    }
    problems.sort_by_key(|problem| (problem.line, problem.column));
    problems.truncate(MOST_PROBLEMS);
    // TypeScript has these numbers for what isn't even TypeScript.
    if problems
        .iter()
        .any(|problem| (1000..2000).contains(&problem.code))
    {
        return Built {
            problems,
            ..Built::default()
        };
    }

    let output = Mutex::new((None, None));
    let options = EmitOptions {
        emit_only: EmitOnly::EmitOnlyJs,
        write_file: Some(&|name, text, _| {
            let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
            match name.ends_with(".map") {
                true => output.1 = Some(text.to_owned()),
                false => output.0 = Some(text.to_owned()),
            }
            Ok(())
        }),
        ..EmitOptions::default()
    };
    program.emit(&ctx, &options);
    let (javascript, map) = output.into_inner().unwrap_or_else(PoisonError::into_inner);
    Built {
        javascript,
        map,
        problems,
    }
}

fn options() -> CompilerOptions {
    CompilerOptions {
        strict: Tristate::True,
        target: ScriptTarget::ES_NEXT,
        module: ModuleKind::ES_NEXT,
        module_resolution: ModuleResolutionKind::BUNDLER,
        // What the engine has. An extension that uses `document` should fail here and not when it
        // runs.
        lib: Some(vec![
            "lib.es2026.d.ts".into(),
            "lib.esnext.disposable.d.ts".into(),
        ]),
        types: Some(Vec::new()),
        isolated_modules: Tristate::True,
        skip_lib_check: Tristate::True,
        single_threaded: Tristate::True,
        source_map: Tristate::True,
        ..CompilerOptions::default()
    }
}

fn describe(source: &str, diagnostic: P<Diagnostic>) -> Problem {
    let mut message = Vec::new();
    write_flattened_diagnostic_message(&mut message, diagnostic, "\n");
    let message = String::from_utf8_lossy(&message).into_owned();
    let hint = hints::find(diagnostic.code(), &message);
    let (line, column) = position(source, diagnostic.pos().unwrap_or(0) as usize);
    Problem {
        line,
        column,
        code: diagnostic.code(),
        message,
        hint: hint.map(Into::into),
    }
}

/// Whether this place is within `assert(...)`.
fn is_in_assert(file: P<SourceFile>, place: u32) -> bool {
    let mut nodes = vec![file.as_node()];
    while let Some(node) = nodes.pop() {
        if node.kind() == Kind::CallExpression
            && let Some(called) = node.expression()
            && is_identifier(called)
            && called.text() == "assert"
        {
            return true;
        }
        node.for_each_child(&mut |child| {
            let (start, end) = (child.pos().source_offset(), child.end().source_offset());
            if start.unwrap_or(0) <= place && place < end.unwrap_or(0) {
                nodes.push(child);
            }
            false
        });
    }
    false
}

/// Finds what ECMAScript's library has and the engine doesn't. For the type checker, that's fine.
fn find_missing(source: &str, file: P<SourceFile>, problems: &mut Vec<Problem>) {
    let mut nodes = vec![file.as_node()];
    while let Some(node) = nodes.pop() {
        node.for_each_child(&mut |child| {
            nodes.push(child);
            false
        });
        if !is_identifier(node) || is_part_of_type_node(node) || is_name_of_something(node) {
            continue;
        }
        if let Some(message) = hints::missing(node.text()) {
            // It isn't `pos`, because that includes the space and the comments in front of it.
            let end = node.end().source_offset().unwrap_or(0) as usize;
            let (line, column) = position(source, end.saturating_sub(node.text().len()));
            problems.push(Problem {
                line,
                column,
                code: 0,
                message: message.into(),
                hint: None,
            });
        }
    }
}

/// Whether it's only a field or the like that has the same name.
fn is_name_of_something(node: P<Node>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let is_name = |name: Option<P<Node>>| name.is_some_and(|name| name.pos() == node.pos());
    match parent.kind() {
        // Only the first part of `Intl.NumberFormat` is a name of its own.
        Kind::PropertyAccessExpression => parent.pos() != node.pos(),
        _ => is_name(parent.name()),
    }
}

/// The line and column, both from 1.
fn position(source: &str, offset: usize) -> (usize, usize) {
    let before = source.get(..offset).unwrap_or(source);
    let line = before.rfind('\n').map_or(0, |end| end + 1);
    (
        before.matches('\n').count() + 1,
        before[line..].chars().count() + 1,
    )
}
