// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Seed copies a bind leaves on runtime thread stacks.
//!
//! Each bind runs in a fresh multi-thread runtime, as hosts spawn it, so
//! every stack starts clean. The runtime records each thread's stack bounds
//! as it starts and drops them as it stops; after the bind, with the
//! runtime idle, the committed pages of every live runtime thread's stack
//! are read and the seed's first sixteen bytes counted. Live frames of an
//! idle thread are read too: across threads, dead and live are not told
//! apart. Each run plants a control value on a blocking thread's stack and
//! must find it. It records; it does not require zero, since neither
//! setting reaches it (an iroh task leaves a copy on another worker). Windows only: the bounds come from
//! `GetCurrentThreadStackLimits` and `VirtualQuery`.

#[cfg(not(windows))]
fn main() {
    println!("bind stack: Windows only, skipped");
}

#[cfg(windows)]
fn main() {
    scan::main();
}

#[cfg(windows)]
mod scan {
    use std::sync::Mutex;
    use std::thread::ThreadId;
    use std::time::Duration;

    use transport::IrohTransport;
    use transport::iroh_transport::DEFAULT_BIND_WIPE;

    const WORKERS: usize = 4;

    #[repr(C)]
    struct MemoryInfo {
        base: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_GUARD: u32 = 0x100;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
        fn VirtualQuery(address: usize, info: *mut MemoryInfo, length: usize) -> usize;
    }

    struct Stack {
        id: ThreadId,
        low: usize,
        high: usize,
    }

    /// Live runtime threads' stacks. A stopping thread waits on this lock,
    /// so no stack is freed while it is read.
    static STACKS: Mutex<Vec<Stack>> = Mutex::new(Vec::new());

    fn started() {
        let (mut low, mut high) = (0, 0);
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        let id = std::thread::current().id();
        STACKS.lock().unwrap().push(Stack { id, low, high });
    }

    fn stopped() {
        let id = std::thread::current().id();
        STACKS.lock().unwrap().retain(|s| s.id != id);
    }

    /// Occurrences of `needle` in the committed, readable pages of `stack`.
    fn count(stack: &Stack, needle: &[u8; 16]) -> usize {
        let mut found = 0;
        let mut at = stack.low;
        while at < stack.high {
            let mut info: MemoryInfo = unsafe { std::mem::zeroed() };
            let n = unsafe { VirtualQuery(at, &mut info, size_of::<MemoryInfo>()) };
            if n == 0 || info.size == 0 {
                break;
            }
            let end = (info.base + info.size).min(stack.high);
            let readable =
                info.state == MEM_COMMIT && info.protect & (PAGE_GUARD | PAGE_NOACCESS) == 0;
            if readable && end > at {
                let mut copy = vec![0u8; end - at];
                unsafe {
                    std::ptr::copy_nonoverlapping(at as *const u8, copy.as_mut_ptr(), copy.len())
                };
                found += copy.windows(16).filter(|w| w == needle).count();
            }
            at = end;
        }
        found
    }

    /// Plant `bytes` below a 16 KiB frame, deeper than an idle thread's
    /// own frames reach.
    #[inline(never)]
    fn plant(bytes: [u8; 32]) {
        let mut pad = [0u8; 16 * 1024];
        std::hint::black_box(&mut pad);
        plant_here(bytes);
    }

    #[inline(never)]
    fn plant_here(bytes: [u8; 32]) {
        let mut on_stack = [0u8; 64];
        on_stack[16..48].copy_from_slice(&bytes);
        std::hint::black_box(&mut on_stack);
    }

    #[derive(Clone, Copy)]
    struct Shape {
        name: &'static str,
        own_thread: bool,
        wipe: usize,
    }

    struct Bound {
        per_worker: Vec<usize>,
        others: usize,
        control_found: bool,
        started_on: Option<usize>,
        resumed_on: Option<usize>,
    }

    /// One bind in a fresh runtime: copies per worker, copies on other
    /// runtime threads, whether the control was found, and the workers the
    /// bind task started and resumed on.
    fn bind_once(shape: Shape, seed: &'static [u8; 32], control: [u8; 32]) -> Bound {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKERS)
            .enable_all()
            .on_thread_start(started)
            .on_thread_stop(stopped)
            .build()
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let workers: Vec<ThreadId> = STACKS.lock().unwrap().iter().map(|s| s.id).collect();
        assert_eq!(workers.len(), WORKERS, "workers recorded at start");
        let (transport, started_on, resumed_on) = rt.block_on(async move {
            tokio::spawn(async move {
                let started_on = std::thread::current().id();
                let transport = IrohTransport::builder_from_seed_ref(seed)
                    .loopback()
                    .bind_on_own_thread(shape.own_thread)
                    .wipe_after_bind(shape.wipe)
                    .bind()
                    .await
                    .unwrap();
                (transport, started_on, std::thread::current().id())
            })
            .await
            .unwrap()
        });
        // On a blocking thread: a worker's later polls overwrote the control
        // under load, and planting on a worker zeroes 16 KiB of its dead stack.
        rt.block_on(async {
            tokio::task::spawn_blocking(move || plant(control))
                .await
                .unwrap()
        });
        std::thread::sleep(Duration::from_millis(200));

        let needle: [u8; 16] = seed[..16].try_into().unwrap();
        let control_needle: [u8; 16] = control[..16].try_into().unwrap();
        let (per_worker, others, control_found) = {
            let stacks = STACKS.lock().unwrap();
            let per_worker = workers
                .iter()
                .map(|id| {
                    stacks
                        .iter()
                        .find(|s| s.id == *id)
                        .map_or(0, |s| count(s, &needle))
                })
                .collect::<Vec<_>>();
            let others = stacks
                .iter()
                .filter(|s| !workers.contains(&s.id))
                .map(|s| count(s, &needle))
                .sum();
            let control_found = stacks.iter().any(|s| count(s, &control_needle) > 0);
            (per_worker, others, control_found)
        };
        let index = |id| workers.iter().position(|w| *w == id);
        let (started_on, resumed_on) = (index(started_on), index(resumed_on));
        rt.block_on(async move { transport.close().await.unwrap() });
        drop(rt);
        Bound {
            per_worker,
            others,
            control_found,
            started_on,
            resumed_on,
        }
    }

    pub fn main() {
        let runs: usize = std::env::var("BIND_STACK_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20);
        // Borrowed from the heap, so the test itself puts no copy on a stack.
        let seed: &'static [u8; 32] =
            Box::leak(Box::new(std::array::from_fn(|i| (i * 167 + 59) as u8)));
        let control: [u8; 32] = std::array::from_fn(|i| (i * 89 + 13) as u8);
        let shapes = [
            Shape {
                name: "neither",
                own_thread: false,
                wipe: 0,
            },
            Shape {
                name: "own thread",
                own_thread: true,
                wipe: 0,
            },
            Shape {
                name: "wipe",
                own_thread: false,
                wipe: DEFAULT_BIND_WIPE,
            },
            Shape {
                name: "both",
                own_thread: true,
                wipe: DEFAULT_BIND_WIPE,
            },
        ];
        for shape in shapes {
            let mut clean = 0;
            for run in 0..runs {
                let b = bind_once(shape, seed, control);
                assert!(
                    b.control_found,
                    "{}: run {run}: the planted control was not found",
                    shape.name
                );
                let total: usize = b.per_worker.iter().sum::<usize>() + b.others;
                clean += usize::from(total == 0);
                println!(
                    "bind stack {}: run {run}: workers {:?}, other runtime threads {}, started on worker {:?}, resumed on {:?}, control found",
                    shape.name, b.per_worker, b.others, b.started_on, b.resumed_on
                );
            }
            println!(
                "bind stack {}: {clean}/{runs} binds left no copy",
                shape.name
            );
        }
    }
}
