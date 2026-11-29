//! The console's audio decoder (`xapu.dll`): Opus packets in, float PCM out.
//!
//! A title connects once for one kind of processing, gets a block of memory
//! for its packets and output, and then queues per-stream commands
//! (activate, process, reset, deactivate) and dequeues one result per
//! command; the order of results is the order of commands.
//!
//! By default each command is decoded synchronously when queued, so its result
//! is ready at once. With `VICTORY_APU_ASYNC=1` (PastiiJay/klbf-lab #243),
//! a per-connection worker thread decodes commands off the title's command-list
//! recording threads in FIFO order and signals the connection's event when a
//! command asks for it.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::alloc::Layout;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Mutex;

use opus_pure::OpusDecoder;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
const QUEUE_FULL: HRESULT = 0x8AC8_1000_u32 as i32;
/// No result yet, which titles poll for.
pub(crate) const PENDING_RESULTS: HRESULT = 0x8AC8_1001_u32 as i32;
const INVALID_COMMAND: HRESULT = 0x8AC8_1002_u32 as i32;
const INVALID_STREAM: HRESULT = 0x8AC8_1003_u32 as i32;
const ALREADY_ACTIVE: HRESULT = 0x8AC8_1005_u32 as i32;
const BAD_PACKET: HRESULT = 0x8AC8_1008_u32 as i32;

/// Processing kinds; only plain decoding is implemented.
const DECODE_OPUS: u32 = 1;

const ACTIVATE: u32 = 1;
const DEACTIVATE: u32 = 2;
const PROCESS: u32 = 3;
const NOTIFY: u32 = 4;
const RESET: u32 = 5;

/// Command option: signal the connection's event when the result is ready.
const SIGNAL: u32 = 1;
/// Connect options.
const DEINTERLEAVED_OUTPUT: u32 = 4;
const RESULT_EVENT: u32 = 8;

/// The longest Opus packet duration at 48 kHz (120 ms).
const MAX_FRAMES: usize = 5760;

#[repr(C)]
pub struct ConnectInput {
    process: u32,
    streams: u32,
    commands_per_stream: u32,
    memory: u32,
    frames_per_output: u32,
    options: u32,
}

#[repr(C)]
pub struct ConnectOutput {
    memory: *mut c_void,
    result_event: HANDLE,
}

/// What every command starts with, and what its result echoes.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct CommandId {
    kind: u32,
    stream: u32,
    sequence: u32,
    options: u32,
    context: u64,
}

#[repr(C, packed)]
struct Activate {
    id: CommandId,
    channels: u32,
    init_length: u32,
    init: *const c_void,
    start_pitch: f32,
    processing_length: u32,
    processing: *mut c_void,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Process {
    id: CommandId,
    pitch_ramp: f32,
    target_pitch: f32,
    first_frame: u32,
    frame_count: u32,
    input_length: u32,
    input: *const u8,
    output_length: u32,
    output: *mut u8,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ApuResult {
    id: CommandId,
    state: u32,
    state_data: u64,
    usec: u64,
    error: HRESULT,
    frames: u32,
    output_length: u32,
    output: *mut u8,
    pitch: f32,
    input_length: u32,
    input: *const u8,
}

// SAFETY: the raw pointers are title addresses carried through, never
// dereferenced after the result is made.
unsafe impl Send for ApuResult {}

pub struct Connection {
    memory: *mut u8,
    layout: Layout,
    event: HANDLE,
    options: u32,
    per_stream: u32,
    state: Mutex<State>,
    /// Per-connection decode thread when `VICTORY_APU_ASYNC=1`.
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct State {
    /// Per-stream decoders when running synchronously (the async worker owns its own).
    streams: Vec<Option<OpusDecoder>>,
    /// Results not yet dequeued, per stream.
    queued: Vec<u32>,
    /// Results in command order; entries still running on the worker have `done == false`.
    results: VecDeque<Entry>,
    commands: u32,
    dequeued: u32,
    /// Command queue to the async worker (`VICTORY_APU_ASYNC=1`).
    jobs: Option<std::sync::mpsc::Sender<(usize, Job)>>,
}

#[derive(Clone, Copy)]
struct Entry {
    result: ApuResult,
    done: bool,
}

/// A queued command passed to the decode worker.
#[derive(Clone, Copy)]
enum Job {
    Activate(u32),
    Deactivate,
    Reset,
    Notify,
    Process(Process),
}

// SAFETY: a `Process` command's pointers reference connection memory which stays
// allocated until `XApuDisconnect`, and `XApuDisconnect` joins the worker first;
// per the console API the title does not reuse packet/output buffers until the
// command's result is dequeued.
unsafe impl Send for Job {}

/// Whether connections spawn an async decode worker (`VICTORY_APU_ASYNC=1`, off by default).
fn asynchronous() -> bool {
    #[cfg(test)]
    if let Some(v) = tests::ASYNC_OVERRIDE.with(std::cell::Cell::get) {
        return v;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_APU_ASYNC").is_some_and(|v| v == "1"))
}

/// Executes `job` on `decoders[stream]` and writes its outcome into `result`.
fn run(
    decoders: &mut [Option<OpusDecoder>],
    options: u32,
    stream: usize,
    job: Job,
    result: &mut ApuResult,
) {
    let decoder = &mut decoders[stream];
    match job {
        Job::Activate(channels) => {
            tracing::debug!(stream, channels, "Opus stream activated");
            result.error = if decoder.is_some() {
                ALREADY_ACTIVE
            } else if !(1..=2).contains(&channels) {
                E_INVALIDARG
            } else {
                match OpusDecoder::new(48_000, channels as usize) {
                    Ok(d) => {
                        *decoder = Some(d);
                        S_OK
                    }
                    Err(_) => E_INVALIDARG,
                }
            };
        }
        Job::Deactivate => *decoder = None,
        Job::Reset => {
            if let Some(d) = decoder {
                let _ = d.reset_state();
            }
        }
        Job::Notify => {}
        Job::Process(command) => match decoder {
            Some(d) => process(d, options, &command, result),
            None => result.error = INVALID_STREAM,
        },
    }
}

/// Borrowed connection pointer for its worker thread.
struct Shared(*const Connection);

// SAFETY: `Connection` outlives its worker (`XApuDisconnect` drops `jobs` and
// joins the worker before freeing `Connection`), and all mutable state is under `state`.
unsafe impl Send for Shared {}

/// Worker loop: executes commands in FIFO order outside `Connection::state`'s lock,
/// marks the oldest pending result done, and signals the connection event if requested.
fn work(
    connection: Shared,
    jobs: std::sync::mpsc::Receiver<(usize, Job)>,
    streams: usize,
) {
    // SAFETY: see `Shared`.
    let connection = unsafe { &*connection.0 };
    let mut decoders: Vec<Option<OpusDecoder>> = (0..streams).map(|_| None).collect();
    while let Ok((stream, job)) = jobs.recv() {
        let Some(mut result) = lock(connection)
            .results
            .iter()
            .find(|e| !e.done)
            .map(|e| e.result)
        else {
            continue;
        };
        run(&mut decoders, connection.options, stream, job, &mut result);
        let id = result.id;
        if let Some(entry) = lock(connection).results.iter_mut().find(|e| !e.done) {
            *entry = Entry { result, done: true };
        }
        if id.options & SIGNAL != 0 && !connection.event.is_null() {
            // SAFETY: the connection's event stays open until after `worker.join()`.
            unsafe { SetEvent(connection.event) };
        }
    }
}

fn lock(c: &Connection) -> std::sync::MutexGuard<'_, State> {
    c.state.lock().unwrap_or_else(|e| e.into_inner())
}

pub extern "system" fn XApuConnect(
    input: *const ConnectInput,
    output: *mut ConnectOutput,
    handle: *mut *mut Connection,
) -> HRESULT {
    if input.is_null() || output.is_null() || handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    let input = unsafe { &*input };
    if !(1..=500).contains(&input.streams)
        || !(1..=16).contains(&input.commands_per_stream)
        || input.memory == 0
    {
        return E_INVALIDARG;
    }
    if input.process != DECODE_OPUS {
        // shortcut: rate conversion (decode-convert, PCM convert) is not
        // implemented; add a resampler if a title connects for it.
        tracing::warn!(
            process = input.process,
            "audio decoder: processing kind not implemented"
        );
        return E_NOTIMPL;
    }
    if input.frames_per_output != 0 {
        return E_INVALIDARG;
    }
    let Ok(layout) = Layout::from_size_align(input.memory as usize, 16) else {
        return E_INVALIDARG;
    };
    // SAFETY: non-zero size.
    let memory = unsafe { std::alloc::alloc_zeroed(layout) };
    if memory.is_null() {
        return E_OUTOFMEMORY;
    }
    let event = if input.options & RESULT_EVENT != 0 {
        // SAFETY: plain auto-reset event, no name.
        unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) }
    } else {
        std::ptr::null_mut()
    };
    let streams = input.streams as usize;
    let async_on = asynchronous();
    tracing::info!(
        streams,
        memory = input.memory,
        options = input.options,
        async_worker = async_on,
        "audio decoder connected"
    );
    let connection = Box::new(Connection {
        memory,
        layout,
        event,
        options: input.options,
        per_stream: input.commands_per_stream,
        state: Mutex::new(State {
            streams: (0..streams).map(|_| None).collect(),
            queued: vec![0; streams],
            results: VecDeque::new(),
            commands: 0,
            dequeued: 0,
            jobs: None,
        }),
        worker: Mutex::new(None),
    });
    let connection = Box::into_raw(connection);
    if async_on {
        let (jobs, queued) = std::sync::mpsc::channel();
        let shared = Shared(connection);
        // SAFETY: just created; freed only in `XApuDisconnect`.
        let c = unsafe { &*connection };
        match std::thread::Builder::new()
            .name("victory-apu".into())
            .spawn(move || work(shared, queued, streams))
        {
            Ok(thread) => {
                lock(c).jobs = Some(jobs);
                *c.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(thread);
            }
            Err(e) => tracing::warn!(
                error = %e,
                "audio decoder: worker thread spawn failed, falling back to synchronous decode"
            ),
        }
    }
    // SAFETY: checked non-null.
    unsafe {
        output.write(ConnectOutput {
            memory: memory.cast(),
            result_event: event,
        });
        handle.write(connection);
    }
    S_OK
}

pub extern "system" fn XApuDisconnect(handle: *mut Connection) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XApuConnect`; disconnected once.
    let connection = unsafe { Box::from_raw(handle) };
    // Drop the sender so the worker drains queued commands and exits before we
    // close the event handle or free connection memory.
    lock(&connection).jobs = None;
    if let Some(worker) = connection
        .worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = worker.join();
    }
    if !connection.event.is_null() {
        // SAFETY: our event.
        unsafe { CloseHandle(connection.event) };
    }
    // SAFETY: allocated in `XApuConnect` with this layout.
    unsafe { std::alloc::dealloc(connection.memory, connection.layout) };
    S_OK
}

pub extern "system" fn XApuEnqueueCommand(
    handle: *mut Connection,
    command: *const CommandId,
    total: *mut u32,
) -> HRESULT {
    if handle.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`; every command starts with an id.
    let (connection, id) = unsafe { (&*handle, command.read_unaligned()) };
    let mut state = lock(connection);
    let stream = id.stream as usize;
    if stream >= state.streams.len() {
        return INVALID_STREAM;
    }
    if state.queued[stream] >= connection.per_stream {
        return QUEUE_FULL;
    }
    let mut result = ApuResult {
        id,
        state: 0,
        state_data: 0,
        usec: 0,
        error: S_OK,
        frames: 0,
        output_length: 0,
        output: std::ptr::null_mut(),
        pitch: 1.0,
        input_length: 0,
        input: std::ptr::null(),
    };
    let job = match id.kind {
        // SAFETY: an activate command is this struct.
        ACTIVATE => Job::Activate(unsafe { command.cast::<Activate>().read_unaligned() }.channels),
        DEACTIVATE => Job::Deactivate,
        RESET => Job::Reset,
        NOTIFY => Job::Notify,
        // SAFETY: a process command is this struct.
        PROCESS => Job::Process(unsafe { command.cast::<Process>().read_unaligned() }),
        _ => return INVALID_COMMAND,
    };
    let done = state.jobs.is_none();
    if done {
        run(&mut state.streams, connection.options, stream, job, &mut result);
    }
    state.queued[stream] += 1;
    state.commands = state.commands.wrapping_add(1);
    state.results.push_back(Entry { result, done });
    if !done
        && let Some(jobs) = &state.jobs
    {
        let _ = jobs.send((stream, job));
    }
    if !total.is_null() {
        // SAFETY: optional out parameter.
        unsafe { total.write(state.commands) };
    }
    if done && id.options & SIGNAL != 0 && !connection.event.is_null() {
        // SAFETY: our event.
        unsafe { SetEvent(connection.event) };
    }
    S_OK
}

/// Decodes one packet into the command's output buffer, keeping the frames
/// from `first_frame` on, at most `frame_count` of them.
fn process(decoder: &mut OpusDecoder, options: u32, command: &Process, result: &mut ApuResult) {
    let channels = decoder.channels();
    let (input, input_length) = (command.input, command.input_length);
    let (output, output_length) = (command.output, command.output_length);
    result.input = input;
    result.input_length = input_length;
    result.output = output;
    if input.is_null() || output.is_null() || input_length == 0 {
        result.error = E_INVALIDARG;
        return;
    }
    // SAFETY: the title's packet in its connection memory.
    let packet = unsafe { std::slice::from_raw_parts(input, input_length as usize) };
    let mut pcm = vec![0f32; MAX_FRAMES * channels];
    let decoded = match decoder.decode(packet, MAX_FRAMES, &mut pcm) {
        Ok(n) => n,
        Err(_) => {
            result.error = BAD_PACKET;
            return;
        }
    };
    let first = (command.first_frame as usize).min(decoded);
    let frames = (decoded - first)
        .min(command.frame_count as usize)
        .min(output_length as usize / (4 * channels));
    let kept = &pcm[first * channels..(first + frames) * channels];
    // SAFETY: the title's output buffer holds `output_length` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(output.cast::<f32>(), frames * channels) };
    if options & DEINTERLEAVED_OUTPUT != 0 && channels == 2 {
        for (i, frame) in kept.as_chunks::<2>().0.iter().enumerate() {
            (out[i], out[frames + i]) = (frame[0], frame[1]);
        }
    } else {
        out.copy_from_slice(kept);
    }
    result.frames = frames as u32;
    result.output_length = (frames * channels * 4) as u32;
}

pub extern "system" fn XApuDequeueResult(handle: *mut Connection, out: *mut ApuResult) -> HRESULT {
    if handle.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`.
    let mut state = lock(unsafe { &*handle });
    if !state.results.front().is_some_and(|e| e.done) {
        return PENDING_RESULTS;
    }
    let Some(Entry { result, .. }) = state.results.pop_front() else {
        return PENDING_RESULTS;
    };
    let stream = result.id.stream as usize;
    state.queued[stream] -= 1;
    state.dequeued = state.dequeued.wrapping_add(1);
    // SAFETY: the title passes room for one result.
    unsafe { out.write_unaligned(result) };
    S_OK
}

pub extern "system" fn XApuGetResultCount(handle: *mut Connection, total: *mut u32) -> u32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: a connection from `XApuConnect`.
    let state = lock(unsafe { &*handle });
    if !total.is_null() {
        // SAFETY: optional out parameter.
        unsafe { total.write(state.dequeued) };
    }
    state.results.iter().take_while(|e| e.done).count() as u32
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "apu",
        dlls: &["xapu.dll"],
        exports: vec![
            hle_export!(XApuConnect),
            hle_export!(XApuDisconnect),
            hle_export!(XApuEnqueueCommand),
            hle_export!(XApuDequeueResult),
            hle_export!(XApuGetResultCount),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{Application, OpusEncoder};

    thread_local! {
        /// Per-test override for [`asynchronous`].
        pub(super) static ASYNC_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    fn id(kind: u32, stream: u32) -> CommandId {
        CommandId {
            kind,
            stream,
            sequence: 7,
            options: 0,
            context: 0x1234,
        }
    }

    #[test]
    fn decodes_opus_as_the_title_drives_it() {
        assert_eq!(size_of::<ApuResult>(), 0x50);
        // 256 mono/stereo streams, two commands each, as the title connects.
        let input = ConnectInput {
            process: DECODE_OPUS,
            streams: 256,
            commands_per_stream: 2,
            memory: 0x10_4000,
            frames_per_output: 0,
            options: 1,
        };
        let mut output = ConnectOutput {
            memory: std::ptr::null_mut(),
            result_event: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
        let base = output.memory.cast::<u8>();

        let activate = Activate {
            id: id(ACTIVATE, 3),
            channels: 2,
            init_length: 0,
            init: std::ptr::null(),
            start_pitch: 1.0,
            processing_length: 0,
            processing: std::ptr::null_mut(),
        };
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const activate).cast(), std::ptr::null_mut()),
            S_OK
        );

        // A 20 ms stereo packet of a 440 Hz tone.
        let tone: Vec<f32> = (0..960 * 2)
            .map(|i| ((i / 2) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut packet = [0u8; 1500];
        let n = encoder.encode(&tone, 960, &mut packet).unwrap();
        // SAFETY: inside the connection memory.
        unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), base, n) };
        let process = Process {
            id: id(PROCESS, 3),
            pitch_ramp: 0.0,
            target_pitch: 1.0,
            first_frame: 0,
            frame_count: 960,
            input_length: n as u32,
            input: base,
            output_length: 0xf00 * 2,
            output: base.wrapping_add(0x14000),
        };
        let mut total = 0;
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const process).cast(), &mut total),
            S_OK
        );
        assert_eq!(total, 2);
        // Two results queued for stream 3: its queue is full.
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const process).cast(), &mut total),
            QUEUE_FULL
        );
        assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 2);

        let mut result = std::mem::MaybeUninit::<ApuResult>::zeroed();
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let first = unsafe { result.assume_init() };
        let (kind, error, context) = (first.id.kind, first.error, first.id.context);
        assert_eq!((kind, error, context), (ACTIVATE, S_OK, 0x1234));
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let decoded = unsafe { result.assume_init() };
        let (kind, error, frames, length) = (
            decoded.id.kind,
            decoded.error,
            decoded.frames,
            decoded.output_length,
        );
        assert_eq!((kind, error, frames, length), (PROCESS, S_OK, 960, 960 * 8));
        // SAFETY: the decoder wrote 960 stereo frames there.
        let pcm =
            unsafe { std::slice::from_raw_parts(base.wrapping_add(0x14000).cast::<f32>(), 1920) };
        let energy: f32 = pcm.iter().map(|s| s * s).sum::<f32>() / 1920.0;
        assert!(energy > 0.01, "decoded a tone, energy {energy}");
        assert_eq!(
            XApuDequeueResult(handle, result.as_mut_ptr()),
            PENDING_RESULTS
        );
        let mut dequeued = 0;
        assert_eq!(XApuGetResultCount(handle, &mut dequeued), 0);
        assert_eq!(dequeued, 2);

        // A process on a stream that was never activated fails in its result.
        let mut stray = process;
        stray.id.stream = 4;
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const stray).cast(), &mut total),
            S_OK
        );
        assert_eq!(XApuDequeueResult(handle, result.as_mut_ptr()), S_OK);
        // SAFETY: written above.
        let error = unsafe { result.assume_init() }.error;
        assert_eq!(error, INVALID_STREAM);
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    /// Runs activate + two stateful packets (second with SIGNAL) + reset + notify + deactivate
    /// in sync (`false`) or async (`true`) mode and returns `(results, pcm)`.
    fn run_sequence(async_mode: bool) -> (Vec<(u32, i32, u32)>, Vec<f32>) {
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        ASYNC_OVERRIDE.with(|a| a.set(Some(async_mode)));
        let input = ConnectInput {
            process: DECODE_OPUS,
            streams: 4,
            commands_per_stream: 8,
            memory: 0x10_4000,
            frames_per_output: 0,
            options: RESULT_EVENT,
        };
        let mut output = ConnectOutput {
            memory: std::ptr::null_mut(),
            result_event: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
        ASYNC_OVERRIDE.with(|a| a.set(None));

        let base = output.memory.cast::<u8>();
        let activate = Activate {
            id: id(ACTIVATE, 1),
            channels: 2,
            init_length: 0,
            init: std::ptr::null(),
            start_pitch: 1.0,
            processing_length: 0,
            processing: std::ptr::null_mut(),
        };
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const activate).cast(), std::ptr::null_mut()),
            S_OK
        );

        let tone: Vec<f32> = (0..960 * 4)
            .map(|i| ((i / 2) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        for (k, signal) in [(0usize, false), (1, true)] {
            let mut packet = [0u8; 1500];
            let n = encoder
                .encode(&tone[k * 1920..(k + 1) * 1920], 960, &mut packet)
                .unwrap();
            let input_at = base.wrapping_add(k * 0x1000);
            // SAFETY: inside the connection memory.
            unsafe { std::ptr::copy_nonoverlapping(packet.as_ptr(), input_at, n) };
            let mut command_id = id(PROCESS, 1);
            command_id.options = if signal { SIGNAL } else { 0 };
            let process = Process {
                id: command_id,
                pitch_ramp: 0.0,
                target_pitch: 1.0,
                first_frame: 0,
                frame_count: 960,
                input_length: n as u32,
                input: input_at,
                output_length: 960 * 8,
                output: base.wrapping_add(0x10000 + k * 0x2000),
            };
            assert_eq!(
                XApuEnqueueCommand(handle, (&raw const process).cast(), std::ptr::null_mut()),
                S_OK
            );
        }
        let reset = id(RESET, 1);
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const reset).cast(), std::ptr::null_mut()),
            S_OK
        );
        let notify = id(NOTIFY, 1);
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const notify).cast(), std::ptr::null_mut()),
            S_OK
        );
        let deactivate = id(DEACTIVATE, 1);
        assert_eq!(
            XApuEnqueueCommand(handle, (&raw const deactivate).cast(), std::ptr::null_mut()),
            S_OK
        );

        if async_mode {
            // SAFETY: connection's event; second packet requested SIGNAL.
            assert_eq!(
                unsafe { WaitForSingleObject(output.result_event, 5000) },
                0,
                "result event was not signaled"
            );
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while XApuGetResultCount(handle, std::ptr::null_mut()) < 6 {
                assert!(std::time::Instant::now() < until, "worker did not finish all commands");
                std::thread::yield_now();
            }
        }
        assert_eq!(XApuGetResultCount(handle, std::ptr::null_mut()), 6);
        let mut results = Vec::new();
        let mut result = std::mem::MaybeUninit::<ApuResult>::zeroed();
        while XApuDequeueResult(handle, result.as_mut_ptr()) == S_OK {
            // SAFETY: initialized by `XApuDequeueResult`.
            let r = unsafe { result.assume_init() };
            results.push((r.id.kind, r.error, r.frames));
        }
        assert_eq!(
            XApuDequeueResult(handle, result.as_mut_ptr()),
            PENDING_RESULTS
        );
        // SAFETY: decoder wrote 960 stereo f32 frames into each output buffer.
        let pcm = unsafe {
            std::slice::from_raw_parts(base.wrapping_add(0x10000).cast::<f32>(), 0x4000 / 4)
        }
        .to_vec();
        assert_eq!(XApuDisconnect(handle), S_OK);
        (results, pcm)
    }

    #[test]
    fn async_worker_matches_sync_order_pcm_and_events() {
        let (sync_res, sync_pcm) = run_sequence(false);
        let (async_res, async_pcm) = run_sequence(true);
        assert_eq!(
            sync_res,
            [
                (ACTIVATE, S_OK, 0),
                (PROCESS, S_OK, 960),
                (PROCESS, S_OK, 960),
                (RESET, S_OK, 0),
                (NOTIFY, S_OK, 0),
                (DEACTIVATE, S_OK, 0),
            ]
        );
        assert_eq!(async_res, sync_res);
        assert!(sync_pcm.iter().any(|s| s.abs() > 0.01));
        assert_eq!(async_pcm, sync_pcm, "bit-identical decoded PCM");
    }

    #[test]
    fn async_disconnect_drains_queued_commands_cleanly() {
        ASYNC_OVERRIDE.with(|a| a.set(Some(true)));
        let input = ConnectInput {
            process: DECODE_OPUS,
            streams: 4,
            commands_per_stream: 4,
            memory: 0x4000,
            frames_per_output: 0,
            options: RESULT_EVENT,
        };
        let mut output = ConnectOutput {
            memory: std::ptr::null_mut(),
            result_event: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        assert_eq!(XApuConnect(&input, &mut output, &mut handle), S_OK);
        ASYNC_OVERRIDE.with(|a| a.set(None));

        for s in 0..4u32 {
            let mut cmd_id = id(PROCESS, s);
            cmd_id.options = SIGNAL;
            let stray = Process {
                id: cmd_id,
                pitch_ramp: 0.0,
                target_pitch: 1.0,
                first_frame: 0,
                frame_count: 960,
                input_length: 4,
                input: output.memory.cast(),
                output_length: 16,
                output: output.memory.cast::<u8>().wrapping_add(0x100 + s as usize * 0x40),
            };
            assert_eq!(
                XApuEnqueueCommand(handle, (&raw const stray).cast(), std::ptr::null_mut()),
                S_OK
            );
        }
        // Disconnect immediately while commands may still be in flight: must join cleanly.
        assert_eq!(XApuDisconnect(handle), S_OK);
    }

    #[test]
    fn async_switch_defaults_off() {
        if std::env::var_os("VICTORY_APU_ASYNC").is_none() {
            ASYNC_OVERRIDE.with(|a| a.set(None));
            assert!(!asynchronous());
        }
    }
}
