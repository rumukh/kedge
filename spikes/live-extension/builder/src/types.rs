use std::sync::{Arc, Mutex};

use tsrs_ast::Diagnostic;
use tsrs_compiler::diagnosticwriter::write_flattened_diagnostic_message;
use tsrs_compiler::{Context, EmitOnly, EmitOptions, ProgramOptions};
use tsrs_core::tspath::ComparePathsOptions;
use tsrs_core::{CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptTarget, Tristate};
use tsrs_vfs::{bundled, vfstest};

use crate::{API, Problem};

const API_PATH: &str = "/sepulkit.d.ts";
const SOURCE_PATH: &str = "/extension.ts";
/// The checker recurses deeply. This is what its own command line reserves. Only the part that is
/// used takes up memory.
const STACK: usize = 512 << 20;

#[derive(Debug)]
pub struct Checked {
    pub problems: Vec<Problem>,
    /// The checker can also remove the types itself. Only filled in when asked for.
    pub javascript: Option<String>,
}

/// Type-checks one extension file against the Sepulkit API.
///
/// The checker keeps everything it allocates until the process ends, so this belongs in a process
/// that does one job and exits.
pub fn check(source: &str, emit: bool) -> Checked {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("type check".into())
            .stack_size(STACK)
            .spawn_scoped(scope, || check_on_this_thread(source, emit))
            .expect("start the type check thread")
            .join()
            .expect("the type checker panicked")
    })
}

fn check_on_this_thread(source: &str, emit: bool) -> Checked {
    let files = vfstest::from_map([(API_PATH, API), (SOURCE_PATH, source)], true);
    let host = tsrs_compiler::new_compiler_host(
        "/",
        Arc::new(bundled::wrap_fs(files)),
        &bundled::lib_path(),
        None,
        None,
        None,
    );
    let options = P::new(CompilerOptions {
        strict: Tristate::True,
        target: ScriptTarget::ES_NEXT,
        module: ModuleKind::ES_NEXT,
        module_resolution: ModuleResolutionKind::BUNDLER,
        // What the engine has. No DOM: an extension that uses `document` or `fetch` should fail here,
        // not at run time.
        lib: Some(vec![
            "lib.es2026.d.ts".into(),
            "lib.esnext.disposable.d.ts".into(),
        ]),
        types: Some(Vec::new()),
        isolated_modules: Tristate::True,
        skip_lib_check: Tristate::True,
        single_threaded: Tristate::True,
        ..CompilerOptions::default()
    });
    let command_line = tsrs_tsoptions::new_parsed_command_line(
        options,
        vec![API_PATH.into(), SOURCE_PATH.into()],
        Vec::new(),
        ComparePathsOptions {
            use_case_sensitive_file_names: true,
            current_directory: "/".into(),
        },
    );
    let ctx = Context::background();
    let program = tsrs_compiler::new_program(&ctx, ProgramOptions::new(P::new(command_line), host))
        .expect("nothing cancels this context");
    let problems: Vec<Problem> = tsrs_compiler::get_diagnostics_of_any_program(
        &ctx,
        program,
        None,
        false,
        &mut |ctx, file| program.get_bind_diagnostics(ctx, file),
        &mut |ctx, file| program.get_semantic_diagnostics(ctx, file),
    )
    .into_iter()
    .map(|diagnostic| describe(source, diagnostic))
    .collect();

    let javascript = (emit && problems.is_empty()).then(|| {
        let output = Mutex::new(String::new());
        program.emit(
            &ctx,
            &EmitOptions {
                emit_only: EmitOnly::EmitOnlyJs,
                write_file: Some(&|_, text, _| {
                    text.clone_into(&mut output.lock().expect("only this thread writes"));
                    Ok(())
                }),
                ..EmitOptions::default()
            },
        );
        output.into_inner().expect("only this thread writes")
    });
    Checked {
        problems,
        javascript,
    }
}

fn describe(source: &str, diagnostic: P<Diagnostic>) -> Problem {
    let mut message = Vec::new();
    write_flattened_diagnostic_message(&mut message, diagnostic, "\n");
    let message = String::from_utf8_lossy(&message).into_owned();
    let offset = diagnostic.pos().unwrap_or(0) as usize;
    crate::problem(source, offset, diagnostic.code(), message)
}
