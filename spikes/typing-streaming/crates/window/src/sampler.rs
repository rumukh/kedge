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
    time::{Duration, Instant},
};

use windows::{
    Wdk::System::Threading::{NtQueryInformationThread, THREADINFOCLASS},
    Win32::{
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
            WindowsProgramming::SYSTEM_THREAD_INFORMATION,
        },
    },
};

const DEPTH: usize = 96;
const INTERVAL: Duration = Duration::from_millis(2);

/// Names of functions by address. Looking one up takes a while.
pub type Names = BTreeMap<usize, String>;

struct Sample {
    at: Instant,
    /// What the kernel says about the thread: its state and why it waits.
    state: (u32, u32),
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
                    let at = Instant::now();
                    let state = kernel_state(handle);
                    let depth = capture(handle, &mut stack);
                    samples.lock().unwrap().push(Sample {
                        at,
                        state,
                        stack: stack[..depth].into(),
                    });
                }
                // SAFETY: opened above and not used again.
                let _ = unsafe { CloseHandle(handle) };
            }
        });
        Self { samples, stop }
    }

    /// What the thread was doing between two times, in one line: how often it was seen in which
    /// kernel state and function. Call it before [`Self::describe`], which forgets the samples.
    pub fn describe_time(&self, from: Instant, to: Instant, names: &mut Names) -> String {
        let samples = self.samples.lock().unwrap();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for sample in samples
            .iter()
            .filter(|sample| (from..to).contains(&sample.at))
        {
            let place = sample.stack.first().map(|&address| {
                names
                    .entry(address)
                    .or_insert_with(|| name_of(address))
                    .clone()
            });
            let state = describe_state(sample.state);
            *seen
                .entry(format!("{state} in {}", place.unwrap_or_default()))
                .or_default() += 1;
        }
        let mut seen = seen.into_iter().collect::<Vec<_>>();
        seen.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        seen.into_iter()
            .map(|(what, count)| format!("{count} x {what}"))
            .collect::<Vec<_>>()
            .join(", ")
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

/// `ThreadSystemThreadInformation`, which the `windows` crate doesn't name.
const ONE_THREAD: THREADINFOCLASS = THREADINFOCLASS(40);

fn kernel_state(thread: HANDLE) -> (u32, u32) {
    let mut info = SYSTEM_THREAD_INFORMATION::default();
    let mut length = 0;
    // SAFETY: the pointer and the size describe `info`, which has the layout for this class.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            ONE_THREAD,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            &mut length,
        )
    };
    if status.is_ok() {
        (info.ThreadState, info.WaitReason)
    } else {
        (u32::MAX, 0)
    }
}

fn describe_state((state, reason): (u32, u32)) -> String {
    match state {
        1 => "ready, but no CPU".into(),
        2 => "running".into(),
        3 => "about to run".into(),
        5 => format!("waits, reason {reason}"),
        7 => "ready, waits for a CPU".into(),
        _ => format!("state {state}"),
    }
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
