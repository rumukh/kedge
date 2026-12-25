//! Samples the call stack of the UI thread, to find out what it does during long stalls. Works
//! without admin rights, unlike Windows' own profilers. For diagnosis only.

#![allow(unsafe_code)]

use std::{
    collections::BTreeMap,
    ffi::c_void,
    fmt::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Diagnostics::Debug::{
            CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, RtlLookupFunctionEntry,
            RtlVirtualUnwind, UNW_FLAG_NHANDLER,
        },
        Threading::{
            GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
            THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
        },
    },
};

const DEPTH: usize = 96;
const INTERVAL: Duration = Duration::from_millis(2);

struct Sample {
    stack: Box<[usize]>,
}

pub struct StackSampler {
    samples: Arc<Mutex<Vec<Sample>>>,
    stop: Arc<AtomicBool>,
}

impl StackSampler {
    /// Samples the calling thread from now on.
    pub fn start() -> Self {
        // SAFETY: takes no arguments.
        let thread = unsafe { GetCurrentThreadId() };
        let (samples, stop) = (Arc::default(), Arc::new(AtomicBool::new(false)));
        std::thread::spawn({
            let (samples, stop): (Arc<Mutex<Vec<Sample>>>, _) =
                (Arc::clone(&samples), stop.clone());
            move || {
                crate::present::raise_thread_priority();
                // SAFETY: no pointers. The handle is closed below.
                let handle = unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                        false,
                        thread,
                    )
                };
                let Ok(handle) = handle else { return };
                let mut stack = [0; DEPTH];
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(INTERVAL);
                    let depth = capture(handle, &mut stack);
                    samples.lock().unwrap().push(Sample {
                        stack: stack[..depth].into(),
                    });
                }
                // SAFETY: opened above and not used again.
                let _ = unsafe { CloseHandle(handle) };
            }
        });
        Self { samples, stop }
    }

    /// Where the time below each of `roots` went, as call trees. Only functions whose name contains
    /// one of `layers` are shown, because GPUI's element tree nests hundreds of generic calls.
    pub fn describe(&self, roots: &[&str], layers: &[&str]) -> String {
        let samples = std::mem::take(&mut *self.samples.lock().unwrap());
        let mut names: BTreeMap<usize, Arc<str>> = BTreeMap::new();
        for &address in samples.iter().flat_map(|sample| &sample.stack) {
            names
                .entry(address)
                .or_insert_with(|| name_of(address).into());
        }
        let mut text = String::new();
        for root in roots {
            let mut tree = Node::default();
            for sample in &samples {
                let mut path = sample
                    .stack
                    .iter()
                    .rev()
                    .map(|address| &*names[address])
                    .skip_while(|name| !name.contains(root))
                    .filter(|name| layers.iter().any(|layer| name.contains(layer)))
                    .collect::<Vec<_>>();
                path.dedup();
                if !path.is_empty() {
                    tree.add(&path);
                }
            }
            writeln!(
                text,
                "{} of {} samples are below {root}",
                tree.count,
                samples.len()
            )
            .unwrap();
            tree.write(&mut text, 0, tree.count);
        }
        text
    }
}
#[derive(Default)]
struct Node {
    count: usize,
    children: BTreeMap<String, Node>,
}

impl Node {
    fn add(&mut self, path: &[&str]) {
        self.count += 1;
        if let Some((first, rest)) = path.split_first() {
            self.children
                .entry((*first).to_owned())
                .or_default()
                .add(rest);
        }
    }

    fn write(&self, text: &mut String, depth: usize, total: usize) {
        let mut children: Vec<_> = self.children.iter().collect();
        children.sort_by_key(|(_, node)| std::cmp::Reverse(node.count));
        for (name, node) in children {
            let share = node.count as f64 * 100. / total as f64;
            if share >= 2. && depth < 24 {
                let name: String = name.chars().take(110).collect();
                writeln!(text, "{share:>5.1} % {}{name}", "  ".repeat(depth)).unwrap();
                node.write(text, depth + 1, total);
            }
        }
    }
}
impl Drop for StackSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The current call stack of another thread of this process, innermost function first.
pub fn stack_of(thread: u32) -> Vec<String> {
    // SAFETY: no pointers. The handle is closed below.
    let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, false, thread) };
    let Ok(handle) = handle else {
        return Vec::new();
    };
    let mut stack = [0; DEPTH];
    let depth = capture(handle, &mut stack);
    // SAFETY: opened above and not used again.
    let _ = unsafe { CloseHandle(handle) };
    stack[..depth]
        .iter()
        .map(|&address| name_of(address))
        .collect()
}

#[repr(align(16))]
struct Registers(CONTEXT);

/// Fills `stack` with return addresses, innermost first, and returns how many there are.
fn capture(thread: HANDLE, stack: &mut [usize; DEPTH]) -> usize {
    let mut depth = 0;
    let mut registers = Registers(CONTEXT {
        ContextFlags: CONTEXT_FULL_AMD64,
        ..Default::default()
    });
    // SAFETY: nothing between suspending and resuming allocates or takes a lock of ours, because
    // the suspended thread may hold it. The unwinder only reads the stopped thread's stack through
    // its unwind tables, and stops at the first frame without a return address.
    unsafe {
        if SuspendThread(thread) == u32::MAX {
            return 0;
        }
        if GetThreadContext(thread, &mut registers.0).is_ok() {
            let context = &mut registers.0;
            while depth < DEPTH && context.Rip != 0 {
                stack[depth] = context.Rip as usize;
                depth += 1;
                let mut image = 0;
                let entry = RtlLookupFunctionEntry(context.Rip, &mut image, None);
                if entry.is_null() {
                    // A function without a frame: the return address is on top of the stack.
                    context.Rip = *(context.Rsp as *const u64);
                    context.Rsp += 8;
                } else {
                    let (mut data, mut frame) = (std::ptr::null_mut::<c_void>(), 0);
                    RtlVirtualUnwind(
                        UNW_FLAG_NHANDLER,
                        image,
                        context.Rip,
                        entry,
                        context,
                        &mut data,
                        &mut frame,
                        None,
                    );
                }
            }
        }
        ResumeThread(thread);
    }
    depth
}

fn name_of(address: usize) -> String {
    let mut name = None;
    backtrace::resolve(address as *mut c_void, |symbol| {
        name = name
            .take()
            .or(symbol.name().map(|name| format!("{name:#}")));
    });
    name.unwrap_or_else(|| "?".into())
}
