use crate::address_space::{Access, AccessKind, AddressSpace, AtomicOp, BarrierWrite, Region, Store};
use crate::control_unit::{self, Instruction};
use crate::geometry::{INITIAL_PC, THREADS_PER_WARP};
use crate::illegal::{Illegal, Violation};
use crate::main_memory::MainMemory;
use crate::path::{Path, Split};
use crate::signals::{Signals, SignalTarget};
use crate::thread::{self, CsrContext, Effect, LoadStore, Thread};
use crate::transfers::{check_blocks, Transfers};

// A barrier holds each set of threads as a mask in one word, bit t for thread
// t (spec/BARRIERS.md §1, §6.6).
const _: () = assert!(THREADS_PER_WARP <= 32, "a barrier's masks are one word each");

/// The threads of `path` as a barrier's mask (spec/BARRIERS.md §1).
pub(crate) fn thread_mask(path: &Path) -> u32 {
    path.threads().fold(0, |mask, t| mask | 1 << t.thread_id)
}

/// The IDs of the threads of `path`, ascending.
fn thread_ids(path: &Path) -> Vec<usize> {
    let mut thread_ids: Vec<usize> = path.threads().map(|t| t.thread_id).collect();
    thread_ids.sort();
    thread_ids
}

/// The value every thread supplies to an instruction that executes once for the
/// active path, given each thread's (spec/ATOMICS.md §1).
fn uniform_operand<T: Copy + PartialEq>(values: &[T]) -> Result<T, Illegal> {
    let first = values[0];
    if values.iter().any(|&v| v != first) {
        return Err(Illegal::NonUniformOperand);
    }
    Ok(first)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warp {
    pub warp_id: usize,
    blocked_paths: Vec<Path>,
    /// The queue of paused paths (spec/EXECUTION-MODEL.md §1): the front,
    /// index 0, runs next.
    paused_paths: Vec<Path>,
    active_path: Option<Path>,
    /// Whether the warp has executed `wdone`: it then takes no more turns
    /// (spec/EXECUTION-MODEL.md §3).
    done: bool,
    /// What the warp's last `wait` left it waiting for. The warp takes no
    /// turn until the count reaches the target, and its next turn clears
    /// this (spec/RACES.md §3.1).
    waiting: Option<SignalTarget>,
}

// Constructors
impl Warp {
    pub fn new(warp_id: usize) -> Self {
        Self {
            warp_id,
            blocked_paths: Vec::with_capacity(THREADS_PER_WARP - 1),
            paused_paths: Vec::with_capacity(THREADS_PER_WARP - 1),
            active_path: Some(Path::new(INITIAL_PC, (0..THREADS_PER_WARP).map(|tid| Box::new(Thread::new(tid))).collect())),
            done: false,
            waiting: None,
        }
    }

    /// Whether the warp has executed `wdone`.
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Whether the warp waits: its last `wait` found the count below the
    /// target, and in `signals` it still is (spec/RACES.md §3.1).
    pub fn is_waiting(&self, signals: &Signals) -> bool {
        self.waiting.is_some_and(|w| !signals.reached(w))
    }

    /// The warp without a wait that is over in `signals`. It keeps that until
    /// its next turn, which may never come, and whether it had to wait depends
    /// on the interleaving. For comparing states.
    #[cfg(test)]
    pub(crate) fn without_a_wait_that_is_over(&self, signals: &Signals) -> Warp {
        Warp { waiting: self.waiting.filter(|&w| !signals.reached(w)), ..self.clone() }
    }
}

// Path access methods
impl Warp {
    pub fn path(&self, thread_id: usize) -> &Path {
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");

        let paths = self.all_paths();
        for path in paths {
            if path.has_thread(thread_id) {
                return path;
            }
        }

        panic!("Missing thread!");
    }

    pub fn path_mut(&mut self, thread_id: usize) -> &mut Path {
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");
        assert!(self.active_path.is_some());

        let paths = self.all_paths_mut();
        for path in paths {
            if path.has_thread(thread_id) {
                return path;
            }
        }

        panic!("Missing thread!");
    }

    pub fn active_path(&self) -> &Path {
        self.active_path.as_ref().unwrap()
    }

    pub fn active_path_mut(&mut self) -> &mut Path {
        self.active_path.as_mut().unwrap()
    }

    pub fn paused_paths(&self) -> &[Path] {
        &self.paused_paths
    }

    pub fn paused_paths_mut(&mut self) -> &mut [Path] {
        &mut self.paused_paths
    }

    pub fn blocked_paths(&self) -> &[Path] {
        &self.blocked_paths
    }

    pub fn blocked_paths_mut(&mut self) -> &mut [Path] {
        &mut self.blocked_paths
    }

    pub fn inactive_paths(&self) -> impl Iterator<Item = &Path> {
        self.paused_paths.iter().chain(self.blocked_paths.iter())
    }

    pub fn inactive_paths_mut(&mut self) -> impl Iterator<Item = &mut Path> {
        self.paused_paths.iter_mut().chain(self.blocked_paths.iter_mut())
    }

    pub fn runnable_paths(&self) -> impl Iterator<Item = &Path> {
        self.active_path.iter().chain(self.paused_paths.iter())
    }

    pub fn runnable_paths_mut(&mut self) -> impl Iterator<Item = &mut Path> {
        self.active_path.iter_mut().chain(self.paused_paths.iter_mut())
    }

    pub fn all_paths(&self) -> impl Iterator<Item = &Path> {
        self.active_path.iter().chain(self.paused_paths.iter()).chain(self.blocked_paths.iter())
    }

    pub fn all_paths_mut(&mut self) -> impl Iterator<Item = &mut Path> {
        self.active_path.iter_mut().chain(self.paused_paths.iter_mut()).chain(self.blocked_paths.iter_mut())
    }

}

// Thread access methods
impl Warp {
    pub fn thread(&self, thread_id: usize) -> &Thread {
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");
        assert!(self.active_path.is_some());

        let paths = self.all_paths();
        for path in paths {
            if let Some(thread) = path.thread(thread_id) {
                return thread;
            }
        }

        panic!("Missing thread!");
    }

    pub fn thread_mut(&mut self, thread_id: usize) -> &mut Thread {
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");
        assert!(self.active_path.is_some());

        let paths = self.all_paths_mut();
        for path in paths {
            if let Some(thread) = path.thread_mut(thread_id) {
                return thread;
            }
        }

        panic!("Missing thread!");
    }

    pub fn threads(&self) -> impl Iterator<Item = &Thread> {
        self.all_paths().flat_map(|p| p.threads())
    }

    pub fn threads_mut(&mut self) -> impl Iterator<Item = &mut Thread> {
        self.all_paths_mut().flat_map(|p| p.threads_mut())
    }
}

/// What one instruction of the active path does. [`Warp::eval`] computes it
/// from the state before the instruction without changing anything, and
/// [`Warp::commit`] applies it. Every illegal act is found in `eval`, before
/// there is a `Step` to commit, so an instruction that is illegal on any thread
/// of the path has no effect (CONTRACT.md §1, guarantee 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The PC of the active path the step was computed from.
    pc: u32,
    /// The threads of that path, bit t for thread t.
    threads: u32,
    /// The effects on each thread of the active path, by thread ID.
    effects: Vec<(usize, Vec<Effect>)>,
    /// Every access the instruction makes to the thread address space, each
    /// thread's in the order of the path's threads. The race checker reads them
    /// (spec/RACES.md §2). A transfer makes one there, to its whole block.
    accesses: Vec<Access>,
    /// The stores of the instruction, none overlapping another. Those of a
    /// `dma.get` are the words it copies.
    stores: Vec<Store>,
    /// The words that a `dma.put` copies to main memory, with their addresses.
    main_memory_writes: Vec<(u32, u32)>,
    /// Whether the instruction issues a transfer.
    issues_transfer: bool,
    /// What `binit` or `bsync` writes to its pair.
    barrier_write: Option<BarrierWrite>,
    /// The signal a `sig` adds one to.
    sig: Option<usize>,
    /// What a `wait` waits for, whether or not the count is there already.
    wait: Option<SignalTarget>,
    /// Where the threads of the active path go next.
    split: Split,
    /// The PC in `next` whose part is the next active path.
    active_pc: u32,
    /// What the instruction does to the warp's paths after the split, if
    /// anything.
    control: Option<Control>,
}

/// What `yield`, `wdone`, `bsync` and `wait` do to the warp
/// (spec/EXECUTION-MODEL.md §2, spec/BARRIERS.md §4, spec/RACES.md §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    /// The active path goes to the back of the queue of paused paths, and the
    /// path at the front becomes active.
    Yield,
    /// The warp finishes.
    Finish,
    /// The active path becomes blocked, and the path at the front of the
    /// queue, which `eval` checked exists, becomes active.
    Block,
    /// The active path combines with the blocked paths whose threads are in
    /// `arrived`, the barrier's *R* before this `bsync`.
    Release { arrived: u32 },
    /// The warp waits, with its active path after the `wait`.
    Wait(SignalTarget),
}

impl Step {
    /// The effects on each thread of the active path, by thread ID.
    pub fn effects(&self) -> &[(usize, Vec<Effect>)] {
        &self.effects
    }

    /// Every access the instruction makes to the thread address space
    /// (spec/RACES.md §2).
    pub fn accesses(&self) -> &[Access] {
        &self.accesses
    }

    /// Whether the instruction makes its accesses once for the whole active
    /// path, not one per thread: an atomic access, `binit`, `bsync` or a
    /// transfer.
    pub fn accesses_once_for_the_path(&self) -> bool {
        self.barrier_write.is_some()
            || self.issues_transfer
            || self.accesses.iter().any(|a| matches!(a.kind, AccessKind::Atomic { .. }))
    }

    /// The PC of the instruction.
    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// The threads of the path that executes it, bit t for thread t.
    pub fn threads(&self) -> u32 {
        self.threads
    }

    /// The signal a `sig` adds one to.
    pub fn sig(&self) -> Option<usize> {
        self.sig
    }

    /// What a `wait` waits for, whether or not the count is there already.
    pub fn wait(&self) -> Option<SignalTarget> {
        self.wait
    }

    /// Whether the step leaves its warp waiting.
    pub fn starts_wait(&self) -> bool {
        matches!(self.control, Some(Control::Wait(_)))
    }

    /// Whether the step is a `wdone`.
    pub fn finishes(&self) -> bool {
        self.control == Some(Control::Finish)
    }
}

// Execution methods
impl Warp {
    /// Executes one instruction of the active path that is not a transfer:
    /// main memory is empty, and what the instruction does to it is lost.
    #[cfg(test)]
    pub fn step(&mut self, address_space: &mut AddressSpace, signals: &mut Signals) -> Result<(), Violation> {
        let (mut main_memory, mut transfers) = (MainMemory::default(), Transfers::default());
        let step = self.eval(address_space, &main_memory, signals, &transfers)?;
        self.commit(step, address_space, &mut main_memory, signals, &mut transfers);
        Ok(())
    }

    /// Computes what the next instruction of the active path does, or the
    /// illegal act it commits, from the warp and the arguments as they are. The
    /// arguments are the machine's, shared by every warp, so they are passed
    /// in, not owned.
    ///
    /// Each thread is evaluated in full before the next, in order of ID, so
    /// the first one that fails is the first offender (CONTRACT.md §4).
    pub fn eval(
        &self, address_space: &AddressSpace, main_memory: &MainMemory, signals: &Signals, transfers: &Transfers,
    ) -> Result<Step, Violation> {
        assert!(!self.done, "a warp that has executed wdone takes no more turns");
        assert!(!self.is_waiting(signals), "a warp that waits takes no turn");
        let path = self.active_path();
        let pc = path.pc();
        let fall_through = path.pc_plus(4).expect("an aligned PC plus 4 is aligned");

        let instruction = control_unit::decode(address_space.fetch(pc)?).ok_or(Illegal::IllegalInstruction)?;
        // What is illegal whichever thread executes it is never a thread's
        // fault, so it is checked here and not while evaluating a thread.
        thread::check_instruction(instruction)?;

        let mut effects = Vec::with_capacity(path.size());
        let mut accesses = Vec::new();
        let mut stores = Vec::new();
        let mut main_memory_writes = Vec::new();
        let mut issues_transfer = false;
        let mut barrier_write = None;
        let mut sig = None;
        let mut wait = None;
        let mut control = None;

        // Names `t` in what evaluating it finds illegal.
        let by = |t: &Thread| {
            let thread_id = t.thread_id;
            move |rule: Illegal| rule.with_culprit(thread_id)
        };

        // Every thread goes to `pc`, and the path stays whole.
        let uniform = |pc| path.eval_split(|_| pc);

        use Instruction::*;
        let next = match instruction {
            Beq { imm, .. } |
            Bne { imm, .. } |
            Blt { imm, .. } |
            Bge { imm, .. } |
            Bltu { imm, .. } |
            Bgeu { imm, .. } => {
                let mut targets = [fall_through; THREADS_PER_WARP];
                for t in path.threads() {
                    // The target is checked only for a thread that takes the
                    // branch.
                    if t.eval_branch(instruction).map_err(by(t))? {
                        targets[t.thread_id] = path.pc_plus(imm).map_err(by(t))?;
                    }
                }
                path.eval_split(|t| targets[t.thread_id])
            },
            Jal { rd, imm } => {
                let target = path.pc_plus(imm)?;
                for t in path.threads() {
                    effects.push((t.thread_id, vec![Effect::WriteX { rd, value: fall_through }]));
                }
                uniform(target)
            },
            Jalr { rd, .. } => {
                let mut targets = [0; THREADS_PER_WARP];
                for t in path.threads() {
                    targets[t.thread_id] = t.eval_jalr(instruction).map_err(by(t))?;
                    effects.push((t.thread_id, vec![Effect::WriteX { rd, value: fall_through }]));
                }
                path.eval_split(|t| targets[t.thread_id])
            },

            Lw { .. } | Flw { .. } | Lb { .. } | Lh { .. } | Lbu { .. } | Lhu { .. } => {
                for t in path.threads() {
                    let load = t.new_load_store(instruction).map_err(by(t))?;
                    accesses.push(load.access(t.thread_id));
                    effects.push((t.thread_id, vec![t.eval_load(load, address_space).map_err(by(t))?]));
                }
                uniform(fall_through)
            },

            Sw { .. } | Fsw { .. } | Sb { .. } | Sh { .. } => {
                let mut lower: Vec<LoadStore> = Vec::with_capacity(path.size());
                for t in path.threads() {
                    let store = t.new_load_store(instruction).map_err(by(t))?;
                    // The offender of a conflict is the thread whose store
                    // overlaps one of a lower ID (CONTRACT.md §4).
                    if lower.iter().any(|s| s.overlap(&store)) {
                        return Err(Illegal::StoreConflict.with_culprit(t.thread_id));
                    }
                    accesses.push(store.access(t.thread_id));
                    stores.push(t.eval_store(self.warp_id, store.clone(), address_space).map_err(by(t))?);
                    lower.push(store);
                }
                uniform(fall_through)
            },
            Csrrw { .. } | Csrrs { .. } | Csrrc { .. } | Csrrwi { .. } | Csrrsi { .. } | Csrrci { .. } => {
                for t in path.threads() {
                    let rank = path.threads().filter(|u| u.thread_id < t.thread_id).count();
                    let context = CsrContext { warp_id: self.warp_id, leader_id: path.leader_id(), rank };
                    effects.push((t.thread_id, t.eval_csr(instruction, context).map_err(by(t))?));
                }
                uniform(fall_through)
            },

            Yield => {
                control = Some(Control::Yield);
                uniform(fall_through)
            },
            Wdone => {
                // spec/EXECUTION-MODEL.md §2, "Finishing".
                if path.size() != THREADS_PER_WARP {
                    return Err(Illegal::PartialWdone.into());
                }
                control = Some(Control::Finish);
                uniform(fall_through)
            },
            WamoAdd { rd, rs1, rs2 } | WamoAnd { rd, rs1, rs2 } | WamoOr { rd, rs1, rs2 }
            | WamoXor { rd, rs1, rs2 } | WamoMin { rd, rs1, rs2 } | WamoMax { rd, rs1, rs2 }
            | WamoMinu { rd, rs1, rs2 } | WamoMaxu { rd, rs1, rs2 } => {
                let op = match instruction {
                    WamoAdd { .. } => AtomicOp::Add,
                    WamoAnd { .. } => AtomicOp::And,
                    WamoOr { .. } => AtomicOp::Or,
                    WamoXor { .. } => AtomicOp::Xor,
                    WamoMin { .. } => AtomicOp::Min,
                    WamoMax { .. } => AtomicOp::Max,
                    WamoMinu { .. } => AtomicOp::Minu,
                    WamoMaxu { .. } => AtomicOp::Maxu,
                    _ => unreachable!(),
                };
                // One access for the whole active path (spec/ATOMICS.md §1).
                let mut operands = Vec::with_capacity(path.size());
                let mut addresses = Vec::with_capacity(path.size());
                for t in path.threads() {
                    addresses.push(t.x(rs1).map_err(by(t))?);
                    operands.push(t.x(rs2).map_err(by(t))?);
                }
                let address = uniform_operand(&addresses)?;
                if !address.is_multiple_of(4) {
                    return Err(Illegal::UnalignedAccess.into());
                }
                // Only memory a store may write may be its target
                // (spec/ATOMICS.md §1, §3).
                match Region::of(address) {
                    Region::Scratchpad => {},
                    Region::Rom => return Err(Illegal::StoreToRom.into()),
                    Region::Unmapped => return Err(Illegal::UnmappedAddress.into()),
                }
                let old = address_space.load(address, 4)?;
                let new = operands.into_iter().fold(old, |value, operand| op.apply(value, operand));
                stores.push(address_space.eval_store(self.warp_id, address, 4, new)?);
                for t in path.threads() {
                    effects.push((t.thread_id, vec![Effect::WriteX { rd, value: old }]));
                }
                accesses.push(Access {
                    thread_ids: thread_ids(path),
                    address,
                    size: 4,
                    kind: AccessKind::Atomic { op, discards_old: rd == 0 },
                });
                uniform(fall_through)
            },
            // A transfer is issued once for the active path, and copies its
            // whole block here (spec/MEMORY.md §3.2, §3.4).
            DmaGet { rd, rs1, rs2, rs3 } | DmaPut { rd, rs1, rs2, rs3 } => {
                let mut operands = Vec::with_capacity(path.size());
                for t in path.threads() {
                    let x = |r| t.x(r).map_err(by(t));
                    operands.push([x(rs1)?, x(rs2)?, x(rs3)?]);
                }
                let [scratchpad_address, main_address, length] = uniform_operand(&operands)?;
                check_blocks(scratchpad_address, main_address, length)?;

                let is_get = matches!(instruction, DmaGet { .. });
                for offset in (0..length).step_by(4) {
                    let (in_scratchpad, in_main) = (scratchpad_address + offset, main_address + offset);
                    if is_get {
                        let value = main_memory.read(in_main)?;
                        stores.push(address_space.eval_store(self.warp_id, in_scratchpad, 4, value)?);
                    } else {
                        main_memory_writes.push((in_main, address_space.load(in_scratchpad, 4)?));
                    }
                }
                accesses.push(Access {
                    thread_ids: thread_ids(path),
                    address: scratchpad_address,
                    size: length,
                    kind: if is_get { AccessKind::Store } else { AccessKind::Load },
                });

                let handle = transfers.eval_issue(self.warp_id)?;
                issues_transfer = true;
                for t in path.threads() {
                    effects.push((t.thread_id, vec![Effect::WriteX { rd, value: handle }]));
                }
                uniform(fall_through)
            },
            // `sig` and `wait` execute once for the active path, on one ID and
            // for `wait` one target (spec/RACES.md §3.1).
            Sig { rs1 } => {
                let mut ids = Vec::with_capacity(path.size());
                for t in path.threads() {
                    ids.push(t.x(rs1).map_err(by(t))?);
                }
                sig = Some(signals.eval_sig(uniform_operand(&ids)?)?);
                uniform(fall_through)
            },
            Wait { rs1, rs2 } => {
                let mut ids = Vec::with_capacity(path.size());
                let mut targets = Vec::with_capacity(path.size());
                for t in path.threads() {
                    ids.push(t.x(rs1).map_err(by(t))?);
                    targets.push(t.x(rs2).map_err(by(t))?);
                }
                // With the count at the target already, the warp continues
                // at once.
                let target = signals.eval_wait(uniform_operand(&ids)?, uniform_operand(&targets)?)?;
                control = (!signals.reached(target)).then_some(Control::Wait(target));
                wait = Some(target);
                uniform(fall_through)
            },
            Binit { rs1, imm } | Bsync { rs1, imm } => {
                // One access for the whole active path, at one address
                // (spec/BARRIERS.md §1, §3).
                let mut addresses = Vec::with_capacity(path.size());
                for t in path.threads() {
                    addresses.push(t.x(rs1).map_err(by(t))?.wrapping_add(imm));
                }
                let address = uniform_operand(&addresses)?;

                AddressSpace::check_pair(address)?;

                let access = |address, size, kind| Access { thread_ids: thread_ids(path), address, size, kind };
                let threads = thread_mask(path);

                if let Binit { .. } = instruction {
                    barrier_write = Some(address_space.eval_binit(self.warp_id, address, threads)?);
                    accesses.push(access(address, 8, AccessKind::Store));
                } else {
                    // spec/BARRIERS.md §4.
                    let barrier = address_space.barrier(address).ok_or(Illegal::NoBarrier)?;
                    if barrier.owner != self.warp_id {
                        return Err(Illegal::BarrierOfAnotherWarp.into());
                    }
                    for t in path.threads() {
                        let thread = 1 << t.thread_id;
                        if thread & !barrier.expected != 0 {
                            return Err(Illegal::UnexpectedThread.with_culprit(t.thread_id));
                        }
                        if thread & barrier.arrived != 0 {
                            return Err(Illegal::ThreadAlreadyArrived.with_culprit(t.thread_id));
                        }
                    }
                    let arrived = barrier.arrived | threads;
                    barrier_write = Some(BarrierWrite::Arrive { address, arrived });
                    accesses.push(access(address, 8, AccessKind::Load));
                    accesses.push(access(address + 4, 4, AccessKind::Store));

                    if arrived == barrier.expected {
                        // The paths it releases must have blocked at this
                        // `bsync` (spec/EXECUTION-MODEL.md §2). A blocked path
                        // waits after the `bsync` that blocked it.
                        let mut released = self.blocked_paths.iter().filter(|p| barrier.arrived & 1 << p.leader_id() != 0);
                        if released.any(|p| p.pc() != fall_through) {
                            return Err(Illegal::ReleaseAtDifferentInstructions.into());
                        }
                        control = Some(Control::Release { arrived: barrier.arrived });
                    } else if self.paused_paths.is_empty() {
                        return Err(Illegal::BlockWithNoPausedPath.into());
                    } else {
                        control = Some(Control::Block);
                    }
                }
                uniform(fall_through)
            },

            // Every other instruction is executed by each thread of the active
            // path on its own state.
            _ => {
                for t in path.threads() {
                    effects.push((t.thread_id, t.eval_other(pc, instruction).map_err(by(t))?));
                }
                uniform(fall_through)
            }
        };

        // The part holding the leader continues (spec/EXECUTION-MODEL.md §2).
        let active_pc = next.pc_of(path.leader_id());

        Ok(Step {
            pc, threads: thread_mask(path), effects, accesses, stores, main_memory_writes, issues_transfer, barrier_write,
            sig, wait, split: next, active_pc, control,
        })
    }

    /// Applies `step`, which [`Warp::eval`] must have computed from this warp
    /// and the other arguments as they are now: nothing may step in between.
    pub fn commit(
        &mut self, step: Step, address_space: &mut AddressSpace, main_memory: &mut MainMemory, signals: &mut Signals,
        transfers: &mut Transfers,
    ) {
        let Step {
            pc, effects, stores, main_memory_writes, issues_transfer, barrier_write, sig, split: next, active_pc, control, ..
        } = step;
        // The warp takes this turn, so what it waited for has come.
        self.waiting = None;
        let mut path = self.active_path.take().unwrap();
        debug_assert_eq!(path.pc(), pc, "a step commits only to the state it was computed from");

        for (tid, effects) in effects {
            path.thread_mut(tid).expect("a step's thread is in the active path").commit(effects);
        }
        for s in stores {
            address_space.commit_store(s);
        }
        for (address, value) in main_memory_writes {
            main_memory.write(address, value);
        }
        if issues_transfer {
            transfers.commit_issue(self.warp_id);
        }
        if let Some(w) = barrier_write {
            address_space.commit_barrier_write(w);
        }
        if let Some(id) = sig {
            signals.commit_sig(id);
        }

        // The other parts join the back of the queue in the split's order,
        // which is their leaders' (spec/EXECUTION-MODEL.md §2).
        for p in path.commit_split(next) {
            if p.pc() == active_pc {
                self.active_path = Some(p);
            } else {
                self.paused_paths.push(p);
            }
        }
        assert!(self.active_path.is_some(), "a step leaves the warp with an active path");

        match control {
            None => {}
            // With no paused path, `yield` does nothing.
            Some(Control::Yield) if self.paused_paths.is_empty() => {}
            Some(Control::Yield) => {
                let front = self.paused_paths.remove(0);
                let yielded = self.active_path.replace(front).expect("checked above");
                self.paused_paths.push(yielded);
            }
            Some(Control::Finish) => self.done = true,
            Some(Control::Wait(waiting)) => self.waiting = Some(waiting),
            Some(Control::Block) => {
                let front = self.paused_paths.remove(0);
                let blocked = self.active_path.replace(front).expect("checked above");
                self.blocked_paths.push(blocked);
            }
            Some(Control::Release { arrived }) => {
                let (released, still_blocked) = std::mem::take(&mut self.blocked_paths)
                    .into_iter()
                    .partition(|p| arrived & 1 << p.leader_id() != 0);
                self.blocked_paths = still_blocked;
                let active = self.active_path.take().expect("checked above");
                self.active_path = Some(Path::combine(active, released));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::{address_space::{ROM_SIZE}, geometry::THREADS_PER_WARP};
    use crate::geometry::{MAIN_MEMORY_SIZE, SCRATCHPAD_BASE, SCRATCHPAD_SIZE};
    use crate::test_code::{dma_get, dma_put};

    /// A ROM holding `words` from address 0.
    fn rom_of(words: &[u32]) -> AddressSpace {
        let mut rom = [0; ROM_SIZE];
        for (i, w) in words.iter().enumerate() {
            rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        AddressSpace::new(Rc::new(rom))
    }

    /// The step of an instruction that needs only the address space.
    fn eval(warp: &Warp, addrs: &AddressSpace) -> Result<Step, Violation> {
        warp.eval(addrs, &MainMemory::default(), &Signals::new(), &Transfers::default())
    }

    fn commit(warp: &mut Warp, step: Step, addrs: &mut AddressSpace) {
        warp.commit(step, addrs, &mut MainMemory::default(), &mut Signals::new(), &mut Transfers::default());
    }

    // RV32I encodings (RISC-V unprivileged ISA, "Load and Store Instructions"),
    // checked against the decoder in `load_store_words_decode_as_written`.
    const LW_X6_0_X5: u32 = 0x0002A303; // lw x6, 0(x5)
    const LW_X5_0_X5: u32 = 0x0002A283; // lw x5, 0(x5)
    const LB_X6_0_X5: u32 = 0x00028303; // lb x6, 0(x5)
    const LH_X6_0_X5: u32 = 0x00029303; // lh x6, 0(x5)
    const LBU_X6_0_X5: u32 = 0x0002C303; // lbu x6, 0(x5)
    const LHU_X6_0_X5: u32 = 0x0002D303; // lhu x6, 0(x5)
    const FLW_F6_0_X5: u32 = 0x0002A307; // flw f6, 0(x5)
    const SB_X6_0_X5: u32 = 0x00628023; // sb x6, 0(x5)
    const SH_X6_0_X5: u32 = 0x00629023; // sh x6, 0(x5)
    const SW_X6_0_X5: u32 = 0x0062A023; // sw x6, 0(x5)
    const FSW_F6_0_X5: u32 = 0x0062A027; // fsw f6, 0(x5)

    // Zicsr encodings (RISC-V unprivileged ISA, "Zicsr") and Dolunay's
    // (spec/ISA.md §3–§4), checked in `csr_and_custom_words_decode_as_written`.
    const CSRWI_FFLAGS_0: u32 = 0x00105073; // csrrwi x0, fflags, 0
    const CSRR_X1_XWARPID: u32 = 0xCC0020F3; // csrrs x1, xwarpid, x0
    const CSRR_X2_XTHRID: u32 = 0xCC102173; // csrrs x2, xthrid, x0
    const CSRR_X3_XROLE: u32 = 0xCC2021F3; // csrrs x3, xrole, x0
    const YIELD: u32 = 0x0000400B;
    const WDONE: u32 = 0x0000000B;
    const BNE_X5_X0_12: u32 = 0x00029663; // bne x5, x0, 12

    /// Where the load tests put one data word per thread, clear of the code.
    const DATA: u32 = 0x100;

    /// `code` from address 0, and at `DATA` one word per thread: thread t's
    /// word is `data_word(t)`.
    fn rom_with_data(code: &[u32]) -> AddressSpace {
        let mut words = vec![0; DATA as usize / 4 + THREADS_PER_WARP];
        words[..code.len()].copy_from_slice(code);
        for tid in 0..THREADS_PER_WARP {
            words[DATA as usize / 4 + tid] = data_word(tid);
        }
        rom_of(&words)
    }

    fn data_word(tid: usize) -> u32 {
        0xA000_0000 | tid as u32
    }

    #[test]
    fn load_store_words_decode_as_written() {
        use control_unit::decode;
        use Instruction::{Flw, Fsw, Lb, Lbu, Lh, Lhu, Lw, Sb, Sh, Sw};
        assert_eq!(decode(LW_X6_0_X5), Some(Lw { rd: 6, rs1: 5, imm: 0 }));
        assert_eq!(decode(LW_X5_0_X5), Some(Lw { rd: 5, rs1: 5, imm: 0 }));
        assert_eq!(decode(LB_X6_0_X5), Some(Lb { rd: 6, rs1: 5, imm: 0 }));
        assert_eq!(decode(LH_X6_0_X5), Some(Lh { rd: 6, rs1: 5, imm: 0 }));
        assert_eq!(decode(LBU_X6_0_X5), Some(Lbu { rd: 6, rs1: 5, imm: 0 }));
        assert_eq!(decode(LHU_X6_0_X5), Some(Lhu { rd: 6, rs1: 5, imm: 0 }));
        assert_eq!(decode(FLW_F6_0_X5), Some(Flw { rd: 6, rs1: 5, imm: 0, rm: 2 }));
        assert_eq!(decode(SB_X6_0_X5), Some(Sb { rs1: 5, rs2: 6, imm: 0 }));
        assert_eq!(decode(SH_X6_0_X5), Some(Sh { rs1: 5, rs2: 6, imm: 0 }));
        assert_eq!(decode(SW_X6_0_X5), Some(Sw { rs1: 5, rs2: 6, imm: 0 }));
        assert_eq!(decode(FSW_F6_0_X5), Some(Fsw { rs1: 5, rs2: 6, imm: 0, rm: 2 }));
    }

    #[test]
    fn csr_and_custom_words_decode_as_written() {
        use control_unit::{decode, Csr};
        use Instruction::{Bne, Csrrs, Csrrwi, Wdone, Yield};
        assert_eq!(decode(CSRWI_FFLAGS_0), Some(Csrrwi { rd: 0, uimm: 0, csr: Csr::FFLAGS }));
        assert_eq!(decode(CSRR_X1_XWARPID), Some(Csrrs { rd: 1, rs1: 0, csr: Csr::XWARPID }));
        assert_eq!(decode(CSRR_X2_XTHRID), Some(Csrrs { rd: 2, rs1: 0, csr: Csr::XTHRID }));
        assert_eq!(decode(CSRR_X3_XROLE), Some(Csrrs { rd: 3, rs1: 0, csr: Csr::XROLE }));
        assert_eq!(decode(YIELD), Some(Yield));
        assert_eq!(decode(WDONE), Some(Wdone));
        assert_eq!(decode(BNE_X5_X0_12), Some(Bne { rs1: 5, rs2: 0, imm: 12 }));
    }

    #[test]
    fn lw_gives_each_thread_the_word_at_its_own_address() {
        let mut addrs = rom_with_data(&[LW_X6_0_X5]);
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA + 4 * t.thread_id as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), 1);
        assert_eq!(warp.active_path().pc(), 4);
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(data_word(tid)), "thread {tid}");
        }
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn lw_reads_every_address_before_writing_rd() {
        // rd = rs1: each thread's address comes from its x5 before the load.
        let mut addrs = rom_with_data(&[LW_X5_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA + 4 * t.thread_id as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(5), Some(data_word(tid)), "thread {tid}");
        }
    }

    #[test]
    fn threads_may_load_the_same_address() {
        // Only stores conflict (CONTRACT.md §2, "Store conflicts are illegal").
        let mut addrs = rom_with_data(&[LW_X6_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(data_word(0)), "thread {tid}");
        }
    }

    /// Steps a warp whose threads all hold `addr(t)` in x5 and `t` in x6, and
    /// checks that the step is `expected` and changes nothing (CONTRACT.md §1,
    /// guarantee 2). A bare `Illegal` expects no thread to be named.
    fn assert_illegal_and_unchanged(instruction: u32, addr: impl Fn(usize) -> u32, expected: impl Into<Violation>) {
        let mut addrs = rom_with_data(&[instruction]);
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, addr(t.thread_id));
            t.xregs.write(6, t.thread_id as u32);
            t.fregs.write(6, t.thread_id as u32);
        }
        let before = warp.clone();

        assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(expected.into()));
        assert_eq!(warp, before);
        assert_eq!(addrs, addrs_before);
    }

    // In the tests below only the last thread breaks the rule, so an illegal
    // act on any one thread of the path is enough.
    const LAST: usize = THREADS_PER_WARP - 1;

    #[test]
    fn an_unaligned_lw_changes_nothing() {
        let addr = |tid| DATA + 4 * tid as u32 + (tid == LAST) as u32;
        assert_illegal_and_unchanged(LW_X6_0_X5, addr, Illegal::UnalignedAccess.with_culprit(LAST));
    }

    #[test]
    fn an_unmapped_lw_changes_nothing() {
        let addr = |tid| if tid == LAST { ROM_SIZE as u32 } else { DATA + 4 * tid as u32 };
        assert_illegal_and_unchanged(LW_X6_0_X5, addr, Illegal::UnmappedAddress.with_culprit(LAST));
    }

    #[test]
    fn stores_to_the_scratchpad_are_read_back_by_later_loads() {
        // sw x6, 0(x5); lw x6, 0(x5) with each thread's own word: thread t
        // stores 3t and reads it back after overwriting x6 with ~t.
        let mut addrs = rom_with_data(&[SW_X6_0_X5, LW_X6_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE + 4 * t.thread_id as u32);
            t.xregs.write(6, 3 * t.thread_id as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        for t in warp.threads_mut() {
            t.xregs.write(6, !(t.thread_id as u32));
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(3 * tid as u32), "thread {tid}");
        }
    }

    #[test]
    fn a_step_lists_each_threads_access() {
        use crate::address_space::AccessKind::{Load, Store};
        // sh x6, 0(x5); lbu x6, 0(x5): each thread its own halfword, then the
        // first byte of it.
        let mut addrs = rom_with_data(&[SH_X6_0_X5, LBU_X6_0_X5]);
        let mut warp = Warp::new(0);
        let addr = |tid: usize| SCRATCHPAD_BASE + 2 * tid as u32;
        for t in warp.threads_mut() {
            t.xregs.write(5, addr(t.thread_id));
            t.xregs.write(6, t.thread_id as u32);
        }
        let expected = |size, kind| -> Vec<Access> {
            (0..THREADS_PER_WARP).map(|tid| Access { thread_ids: vec![tid], address: addr(tid), size, kind }).collect()
        };

        let step = eval(&warp, &addrs).unwrap();
        assert_eq!(step.accesses(), expected(2, Store));
        commit(&mut warp, step, &mut addrs);
        let step = eval(&warp, &addrs).unwrap();
        assert_eq!(step.accesses(), expected(1, Load));
    }

    #[test]
    fn an_instruction_that_touches_no_memory_lists_no_access() {
        // The fetch is not an access (spec/RACES.md §2).
        const ADDI_X6_X0_1: u32 = 0x00100313; // addi x6, x0, 1
        assert_eq!(control_unit::decode(ADDI_X6_X0_1), Some(Instruction::Addi { rd: 6, rs1: 0, imm: 1 }));
        let addrs = rom_of(&[ADDI_X6_X0_1]);
        assert_eq!(eval(&Warp::new(0), &addrs).unwrap().accesses(), []);
    }

    #[test]
    fn loading_an_unwritten_scratchpad_word_changes_nothing() {
        // spec/MEMORY.md §2, "Initial contents".
        let addr = |tid| SCRATCHPAD_BASE + 4 * tid as u32;
        assert_illegal_and_unchanged(LW_X6_0_X5, addr, Illegal::UnwrittenMemory.with_culprit(0));
    }

    #[test]
    fn fetching_from_the_scratchpad_is_illegal() {
        // spec/MEMORY.md §1. The jump itself is legal; the fetch after it is not.
        const JALR_X0_0_X5: u32 = 0x00028067; // jalr x0, 0(x5)
        assert_eq!(control_unit::decode(JALR_X0_0_X5), Some(Instruction::Jalr { rd: 0, rs1: 5, imm: 0 }));
        let mut addrs = rom_of(&[JALR_X0_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(warp.active_path().pc(), SCRATCHPAD_BASE);
        assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(Illegal::FetchFromScratchpad.into()));
    }

    // Warp-level atomics, custom-2 (spec/ISA.md §4), checked against the
    // decoder in `wamo_words_decode_as_written`.
    const WAMOADD_X7_X6_X5: u32 = 0x006283DB; // wamo.add x7, x6, (x5)
    const WAMOMIN_X7_X6_X5: u32 = 0x806283DB; // wamo.min x7, x6, (x5)
    const WAMOMINU_X7_X6_X5: u32 = 0xC06283DB; // wamo.minu x7, x6, (x5)
    const WAMOADD_X0_X6_X5: u32 = 0x0062805B; // wamo.add x0, x6, (x5)
    const WAMOADD_X7_X8_X5: u32 = 0x008283DB; // wamo.add x7, x8, (x5)

    #[test]
    fn wamo_words_decode_as_written() {
        use control_unit::decode;
        use Instruction::{WamoAdd, WamoMin, WamoMinu};
        assert_eq!(decode(WAMOADD_X7_X6_X5), Some(WamoAdd { rd: 7, rs1: 5, rs2: 6 }));
        assert_eq!(decode(WAMOMIN_X7_X6_X5), Some(WamoMin { rd: 7, rs1: 5, rs2: 6 }));
        assert_eq!(decode(WAMOMINU_X7_X6_X5), Some(WamoMinu { rd: 7, rs1: 5, rs2: 6 }));
        assert_eq!(decode(WAMOADD_X0_X6_X5), Some(WamoAdd { rd: 0, rs1: 5, rs2: 6 }));
        assert_eq!(decode(WAMOADD_X7_X8_X5), Some(WamoAdd { rd: 7, rs1: 5, rs2: 8 }));
    }

    /// Runs `instruction` once on a warp whose threads all hold the scratchpad
    /// word's address in x5 and `operand(t)` in x6, the word holding `old`.
    /// Returns the step's accesses, the warp, and the word after.
    fn run_wamo(instruction: u32, old: u32, operand: impl Fn(usize) -> u32) -> (Vec<Access>, Warp, u32) {
        let mut addrs = rom_of(&[instruction]);
        let store = addrs.eval_store(0, SCRATCHPAD_BASE, 4, old).unwrap();
        addrs.commit_store(store);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE);
            t.xregs.write(6, operand(t.thread_id));
        }
        let step = eval(&warp, &addrs).unwrap();
        let accesses = step.accesses().to_vec();
        commit(&mut warp, step, &mut addrs);
        (accesses, warp, addrs.load(SCRATCHPAD_BASE, 4).unwrap())
    }

    #[test]
    fn wamo_combines_every_threads_operand_and_gives_each_the_old_value() {
        // spec/ATOMICS.md §1: one access for the path; rd of every thread
        // gets the old value.
        let (accesses, warp, new) = run_wamo(WAMOADD_X7_X6_X5, 100, |tid| tid as u32 + 1);
        let n = THREADS_PER_WARP as u32;
        assert_eq!(new, 100 + n * (n + 1) / 2);
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(7), Some(100), "thread {tid}");
        }
        assert_eq!(accesses, [Access {
            thread_ids: (0..THREADS_PER_WARP).collect(),
            address: SCRATCHPAD_BASE,
            size: 4,
            kind: AccessKind::Atomic { op: AtomicOp::Add, discards_old: false },
        }]);
    }

    #[test]
    fn wamo_min_compares_signed_and_minu_unsigned() {
        // Operands -1, 0, 1, ... : the signed minimum is -1, the unsigned 0.
        let operand = |tid: usize| (tid as u32).wrapping_sub(1);
        assert_eq!(run_wamo(WAMOMIN_X7_X6_X5, 5, operand).2, u32::MAX);
        assert_eq!(run_wamo(WAMOMINU_X7_X6_X5, 5, operand).2, 0);
    }

    #[test]
    fn wamo_with_rd_x0_discards_the_old_value() {
        let (accesses, warp, new) = run_wamo(WAMOADD_X0_X6_X5, 1, |_| 1);
        assert_eq!(new, 1 + THREADS_PER_WARP as u32);
        assert_eq!(warp.thread(0).xregs.read(7), None);
        assert_eq!(accesses[0].kind, AccessKind::Atomic { op: AtomicOp::Add, discards_old: true });
    }

    #[test]
    fn wamo_on_different_addresses_changes_nothing() {
        let addr = |tid| SCRATCHPAD_BASE + 4 * (tid == LAST) as u32;
        assert_illegal_and_unchanged(WAMOADD_X7_X6_X5, addr, Illegal::NonUniformOperand);
    }

    #[test]
    fn wamo_where_a_store_could_not_go_changes_nothing() {
        // spec/ATOMICS.md §1: misaligned, read-only or unmapped; and the old
        // word must have been written (spec/MEMORY.md §2).
        assert_illegal_and_unchanged(WAMOADD_X7_X6_X5, |_| SCRATCHPAD_BASE + 2, Illegal::UnalignedAccess);
        assert_illegal_and_unchanged(WAMOADD_X7_X6_X5, |_| DATA, Illegal::StoreToRom);
        assert_illegal_and_unchanged(WAMOADD_X7_X6_X5, |_| ROM_SIZE as u32, Illegal::UnmappedAddress);
        assert_illegal_and_unchanged(WAMOADD_X7_X6_X5, |_| SCRATCHPAD_BASE, Illegal::UnwrittenMemory);
        assert_illegal_and_unchanged(WAMOADD_X7_X8_X5, |_| SCRATCHPAD_BASE, Illegal::UnwrittenRegister.with_culprit(0));
    }

    #[test]
    fn xrank_counts_the_lower_threads_of_the_active_path() {
        // spec/ISA.md §3. Odd threads branch away; the even ones, led by
        // thread 0, read xrank: thread 2k has k even threads below it.
        const CSRR_X8_XRANK: u32 = 0xCC502473; // csrrs x8, xrank, x0
        assert_eq!(
            control_unit::decode(CSRR_X8_XRANK),
            Some(Instruction::Csrrs { rd: 8, rs1: 0, csr: control_unit::Csr::XRANK })
        );
        let mut addrs = rom_of(&[BNE_X5_X0_12, CSRR_X8_XRANK]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, t.thread_id as u32 % 2);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        for tid in 0..THREADS_PER_WARP {
            let expected = if tid % 2 == 0 { Some(tid as u32 / 2) } else { None };
            assert_eq!(warp.thread(tid).xregs.read(8), expected, "thread {tid}");
        }
    }

    #[test]
    fn a_store_conflict_changes_nothing() {
        // The last thread stores to thread 0's address. Their values differ.
        let addr = |tid| SCRATCHPAD_BASE + 4 * if tid == LAST { 0 } else { tid as u32 };
        assert_illegal_and_unchanged(SW_X6_0_X5, addr, Illegal::StoreConflict.with_culprit(LAST));
    }

    #[test]
    fn a_store_conflict_is_illegal_whatever_the_values() {
        // Every thread stores the same value to the same address.
        let mut addrs = rom_with_data(&[SW_X6_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE);
            t.xregs.write(6, 7);
        }
        let before = warp.clone();

        if THREADS_PER_WARP > 1 {
            assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(Illegal::StoreConflict.with_culprit(1)));
            assert_eq!(warp, before);
        }
    }

    #[test]
    fn a_csr_access_names_a_thread_only_for_the_value_it_writes() {
        // Only the last thread's x6 sets frm.
        let cases = [
            (0x00331073, Illegal::NonzeroFrm.with_culprit(LAST)), // csrrw x0, fcsr, x6
            (0xCC031073, Illegal::ReadOnlyCsr.into()),         // csrrw x0, xwarpid, x6
            (0x7C031073, Illegal::NoSuchCsr.into()),           // csrrw x0, 0x7C0, x6
            (0x001013F3, Illegal::UnwrittenRegister.with_culprit(0)), // csrrw x7, fflags, x0
        ];
        for (instruction, expected) in cases {
            let mut addrs = rom_of(&[instruction]);
            let mut warp = Warp::new(0);
            for t in warp.threads_mut() {
                t.xregs.write(6, if t.thread_id == LAST { 1 << 5 } else { 0 });
            }
            assert_step_illegal(&mut warp, &mut addrs, expected);
        }
    }

    #[test]
    fn a_sw_to_rom_changes_nothing() {
        let addr = |tid| if tid == LAST { DATA } else { SCRATCHPAD_BASE + 4 * tid as u32 };
        assert_illegal_and_unchanged(SW_X6_0_X5, addr, Illegal::StoreToRom.with_culprit(LAST));
    }

    #[test]
    fn an_unaligned_sw_changes_nothing() {
        let addr = |tid| SCRATCHPAD_BASE + 4 * tid as u32 + 2 * (tid == LAST) as u32;
        assert_illegal_and_unchanged(SW_X6_0_X5, addr, Illegal::UnalignedAccess.with_culprit(LAST));
    }

    #[test]
    fn an_unmapped_sw_changes_nothing() {
        let addr = |tid| if tid == LAST { ROM_SIZE as u32 } else { SCRATCHPAD_BASE + 4 * tid as u32 };
        assert_illegal_and_unchanged(SW_X6_0_X5, addr, Illegal::UnmappedAddress.with_culprit(LAST));
    }

    #[test]
    fn a_sw_to_distinct_addresses_steps_the_path() {
        let mut addrs = rom_with_data(&[SW_X6_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE + 4 * t.thread_id as u32);
            t.xregs.write(6, t.thread_id as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), 1);
        assert_eq!(warp.active_path().pc(), 4);
        for tid in 0..THREADS_PER_WARP as u32 {
            assert_eq!(addrs.load(SCRATCHPAD_BASE + 4 * tid, 4), Ok(tid), "thread {tid}");
        }
    }

    #[test]
    fn subword_stores_conflict_only_on_overlapping_bytes() {
        // Different bytes of one word do not conflict (CONTRACT.md §2, "Store
        // conflicts are illegal"): thread t stores to byte `size * t`.
        for (instruction, size) in [(SB_X6_0_X5, 1), (SH_X6_0_X5, 2)] {
            let mut addrs = rom_of(&[instruction]);
            let mut warp = Warp::new(0);
            for t in warp.threads_mut() {
                t.xregs.write(5, SCRATCHPAD_BASE + size * t.thread_id as u32);
                t.xregs.write(6, t.thread_id as u32);
            }
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
            assert_eq!(warp.all_paths().count(), 1);
            assert_eq!(warp.active_path().pc(), 4);

            if THREADS_PER_WARP > 1 {
                let addr = |tid| SCRATCHPAD_BASE + size * if tid == LAST { 0 } else { tid as u32 };
                assert_illegal_and_unchanged(instruction, addr, Illegal::StoreConflict.with_culprit(LAST));
            }
        }
    }

    #[test]
    fn illegal_subword_stores_change_nothing() {
        let rom = |tid| if tid == LAST { DATA } else { SCRATCHPAD_BASE + tid as u32 };
        assert_illegal_and_unchanged(SB_X6_0_X5, rom, Illegal::StoreToRom.with_culprit(LAST));
        let unaligned = |tid| SCRATCHPAD_BASE + 2 * tid as u32 + (tid == LAST) as u32;
        assert_illegal_and_unchanged(SH_X6_0_X5, unaligned, Illegal::UnalignedAccess.with_culprit(LAST));
    }

    #[test]
    fn eval_changes_nothing_and_commit_does_what_step_does() {
        let programs: [&[u32]; 4] = [
            &[0x00029663],  // bne x5, x0, 12: diverges
            &[0x008280E7],  // jalr x1, 8(x5): diverges
            &[LW_X6_0_X5],
            &[SW_X6_0_X5],
        ];
        for program in programs {
            let mut addrs = rom_with_data(program);
            let mut stepped = Warp::new(0);
            for t in stepped.threads_mut() {
                let tid = t.thread_id as u32;
                t.xregs.write(5, if program == [SW_X6_0_X5] { SCRATCHPAD_BASE + 4 * tid } else { DATA + 4 * tid });
                t.xregs.write(6, tid);
            }
            let mut committed = stepped.clone();
            let addrs_before = addrs.clone();

            let step = eval(&committed, &addrs).unwrap();
            assert_eq!(eval(&committed, &addrs).unwrap(), step, "program {program:08x?}");
            assert_eq!(committed, stepped, "program {program:08x?}");
            assert_eq!(addrs, addrs_before, "program {program:08x?}");

            commit(&mut committed, step, &mut addrs);
            stepped.step(&mut addrs_before.clone(), &mut Signals::new()).unwrap();
            assert_eq!(committed, stepped, "program {program:08x?}");
        }
    }

    #[test]
    fn a_basic_warp_run() {
        // The first and the last thread, so the test holds for any geometry.
        const LAST: usize = THREADS_PER_WARP - 1;
        let mut addrs = rom_of(&[
            0x00000393, // addi x7, x0, 0
            0x00138393, // addi x7, x7, 1
            0xFFDFF0EF, // jal x1, -4
        ]);
        let addrs_before = addrs.clone();

        let mut warp = Warp::new(0);
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(warp.active_path().pc(), 4);
        assert_eq!(warp.thread(0).xregs.read(7), Some(0));
        assert_eq!(warp.thread(LAST).xregs.read(7), Some(0));

        for i in 1..1_000_000u32 {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
            assert_eq!(warp.active_path().pc(), 4);
            assert_eq!(warp.thread(0).xregs.read(1), Some(12));
            assert_eq!(warp.thread(LAST).xregs.read(1), Some(12));
            assert_eq!(warp.thread(0).xregs.read(7), Some(i));
            assert_eq!(warp.thread(LAST).xregs.read(7), Some(i));
        }
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn an_illegal_instruction_changes_nothing() {
        let mut addrs = rom_of(&[CSRWI_FFLAGS_0, 0x0010D0D3]); // fadd.s f1, f1, f1 with rm = 101
        let addrs_before = addrs.clone();

        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.fregs.write(1, 0);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let before = warp.clone();
        assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(Illegal::ReservedRoundingMode.into()));
        assert_eq!(warp, before);
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn reading_an_unwritten_register_on_one_thread_changes_nothing() {
        // Every thread but the last has written x7 (CONTRACT.md §2, "Initial
        // state"), and each instruction reads it.
        use Instruction::{Bne, Jalr, Lw, Sw};
        let words = [
            (0x00729663, Bne { rs1: 5, rs2: 7, imm: 12 }), // bne x5, x7, 12
            (0x000380E7, Jalr { rd: 1, rs1: 7, imm: 0 }),  // jalr x1, 0(x7)
            (0x0003A303, Lw { rd: 6, rs1: 7, imm: 0 }),    // lw x6, 0(x7)
            (0x0072A023, Sw { rs1: 5, rs2: 7, imm: 0 }),   // sw x7, 0(x5)
        ];
        for (word, instruction) in words {
            assert_eq!(control_unit::decode(word), Some(instruction));
            let mut addrs = rom_of(&[word]);
            let addrs_before = addrs.clone();
            let mut warp = Warp::new(0);
            for t in warp.threads_mut() {
                t.xregs.write(5, SCRATCHPAD_BASE + 4 * t.thread_id as u32);
                if t.thread_id != LAST {
                    t.xregs.write(7, DATA);
                }
            }
            let before = warp.clone();

            assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(Illegal::UnwrittenRegister.with_culprit(LAST)), "{instruction:?}");
            assert_eq!(warp, before, "{instruction:?}");
            assert_eq!(addrs, addrs_before, "{instruction:?}");
        }
    }

    #[test]
    fn id_csrs_read_the_warp_and_the_thread() {
        let mut addrs = rom_of(&[CSRR_X1_XWARPID, CSRR_X2_XTHRID]);
        let mut warp = Warp::new(1);
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(1), Some(1), "thread {tid}");
            assert_eq!(warp.thread(tid).xregs.read(2), Some(tid as u32), "thread {tid}");
        }
    }

    #[test]
    fn xrole_is_zero_only_on_the_leader_of_the_path_that_reads_it() {
        // Even threads read xrole in a path led by thread 0, then yield to the
        // odd threads, which read it in a path led by thread 1.
        if THREADS_PER_WARP < 2 {
            return;
        }
        let mut addrs = rom_of(&[BNE_X5_X0_12, CSRR_X3_XROLE, YIELD, CSRR_X3_XROLE]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id % 2) as u32);
        }
        for _ in 0..4 {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
        }
        for tid in 0..THREADS_PER_WARP {
            let leader = tid % 2;
            assert_eq!(warp.thread(tid).xregs.read(3), Some((tid != leader) as u32), "thread {tid}");
        }
    }

    // `yield` and `wdone` (spec/EXECUTION-MODEL.md §2).

    #[test]
    fn yield_with_no_paused_path_only_steps_the_path() {
        let mut addrs = rom_of(&[YIELD]);
        let mut warp = Warp::new(0);
        let mut expected = warp.clone();
        expected.active_path_mut().set_pc(4);
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(warp, expected);
    }

    #[test]
    fn yield_puts_the_active_path_at_the_back_of_the_queue_and_runs_the_front() {
        if THREADS_PER_WARP < 3 {
            return;
        }
        // jalr splits the warp three ways, as in the jalr test below; the
        // leader's part, at 0x110, yields.
        let mut words = vec![0; 0x110 / 4 + 1];
        words[0] = 0x008280E7; // jalr x1, 8(x5)
        words[0x110 / 4] = YIELD;
        let mut addrs = rom_of(&words);
        let mut warp = Warp::new(0);
        let x5 = [0x108, 0x100, 0x104];
        for t in warp.threads_mut() {
            t.xregs.write(5, x5[t.thread_id % 3]);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(active(&warp), (0, 0x110));
        assert_eq!(paused(&warp), [(1, 0x108), (2, 0x10C)]);

        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(active(&warp), (1, 0x108));
        assert_eq!(paused(&warp), [(2, 0x10C), (0, 0x114)]);
    }

    #[test]
    fn wdone_finishes_the_warp() {
        let mut addrs = rom_of(&[WDONE]);
        let mut warp = Warp::new(0);
        assert!(!warp.is_done());
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert!(warp.is_done());
    }

    #[test]
    fn wdone_from_part_of_the_warp_is_illegal_and_changes_nothing() {
        if THREADS_PER_WARP < 2 {
            return;
        }
        // The even threads fall through to wdone; the odd ones wait at 12.
        let mut addrs = rom_of(&[BNE_X5_X0_12, WDONE]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id % 2) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let before = warp.clone();
        assert_eq!(warp.step(&mut addrs, &mut Signals::new()), Err(Illegal::PartialWdone.into()));
        assert_eq!(warp, before);
    }

    /// Each paused path as (leader, PC), front of the queue first.
    fn paused(warp: &Warp) -> Vec<(usize, u32)> {
        warp.paused_paths().iter().map(|p| (p.leader_id(), p.pc())).collect()
    }

    /// The active path as (leader, PC).
    fn active(warp: &Warp) -> (usize, u32) {
        (warp.active_path().leader_id(), warp.active_path().pc())
    }

    // After a split, the part holding the leader stays active, and the others
    // join the back of the queue in their leaders' order
    // (spec/EXECUTION-MODEL.md §2).

    #[test]
    fn the_leaders_part_stays_active_when_it_takes_the_branch() {
        // Thread 0 takes the branch, so the fall-through part is paused.
        if THREADS_PER_WARP < 2 {
            return;
        }
        let mut addrs = rom_of(&[0x00029663]); // bne x5, x0, 12
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id % 2 == 0) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(active(&warp), (0, 12));
        assert_eq!(paused(&warp), [(1, 4)]);
    }

    #[test]
    fn the_leaders_part_stays_active_after_jalr_and_the_rest_queue_in_leader_order() {
        // The leader's target is the highest of the three, so neither PC
        // order nor the last part would pick it.
        if THREADS_PER_WARP < 3 {
            return;
        }
        let mut addrs = rom_of(&[0x008280E7]); // jalr x1, 8(x5)
        let mut warp = Warp::new(0);
        let x5 = [0x108, 0x100, 0x104];
        for t in warp.threads_mut() {
            t.xregs.write(5, x5[t.thread_id % 3]);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(active(&warp), (0, 0x110));
        assert_eq!(paused(&warp), [(1, 0x108), (2, 0x10C)]);
    }

    #[test]
    fn paused_paths_queue_in_the_order_they_were_paused() {
        // The second split pauses the path led by thread 1 behind the one led
        // by thread 2, which the first split paused.
        if THREADS_PER_WARP < 3 {
            return;
        }
        const BNE_X6_X0_12: u32 = 0x00031663;
        assert_eq!(control_unit::decode(BNE_X6_X0_12), Some(Instruction::Bne { rs1: 6, rs2: 0, imm: 12 }));
        let mut addrs = rom_of(&[
            0x00029663,   // 0x0: bne x5, x0, 12   threads 2 and up go to 0xc
            BNE_X6_X0_12, // 0x4: bne x6, x0, 12   thread 1 goes to 0x10
        ]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id >= 2) as u32);
            t.xregs.write(6, (t.thread_id == 1) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(active(&warp), (0, 0x8));
        assert_eq!(paused(&warp), [(2, 0xC), (1, 0x10)]);
    }

    #[test]
    fn a_branch_all_threads_agree_on_keeps_one_path() {
        let mut addrs = rom_of(&[
            0x00000463, // 0x0: beq x0, x0, 8   taken
            0x00000013, // 0x4: addi x0, x0, 0
            0xFE001CE3, // 0x8: bne x0, x0, -8  not taken
            0xFE005AE3, // 0xc: bge x0, x0, -12 taken
        ]);
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for expected_pc in [0x8, 0xc, 0x0] {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
            assert_eq!(warp.all_paths().count(), 1);
            assert_eq!(warp.active_path().pc(), expected_pc);
        }
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn a_branch_threads_disagree_on_splits_the_path_by_outcome() {
        let mut addrs = rom_of(&[0x00029663]); // bne x5, x0, 12
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id % 2) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), 2);
        for tid in 0..THREADS_PER_WARP {
            let expected_pc = if tid % 2 == 1 { 12 } else { 4 };
            assert_eq!(warp.path(tid).pc(), expected_pc, "thread {tid}");
        }
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn a_branch_to_the_next_instruction_keeps_one_path() {
        // A path splits only where its threads' next PCs differ (CONTRACT.md
        // §2, "Execution"), and here both outcomes go to pc + 4.
        let mut addrs = rom_of(&[0x00029263]); // bne x5, x0, 4
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, (t.thread_id % 2) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), 1);
        assert_eq!(warp.active_path().pc(), 4);
    }

    #[test]
    fn jalr_splits_the_path_by_target_and_links_every_thread() {
        let mut addrs = rom_of(&[0x008280E7]); // jalr x1, 8(x5)
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, 0x100 + 4 * (t.thread_id % 3) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), THREADS_PER_WARP.min(3));
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.path(tid).pc(), 0x108 + 4 * (tid % 3) as u32, "thread {tid}");
            assert_eq!(warp.thread(tid).xregs.read(1), Some(4), "thread {tid}");
        }
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn jalr_reads_rs1_before_linking_and_clears_bit_0_of_the_target() {
        // RISC-V unprivileged ISA, "Unconditional Jumps": the target is
        // rs1 + imm with its least-significant bit set to zero.
        let mut addrs = rom_of(&[0x010282E7]); // jalr x5, 16(x5)
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, 0x101);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();

        assert_eq!(warp.all_paths().count(), 1);
        assert_eq!(warp.active_path().pc(), 0x110);
        assert_eq!(warp.thread(0).xregs.read(5), Some(4));
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn flw_reads_and_fsw_stores_or_conflicts() {
        let mut addrs = rom_with_data(&[FLW_F6_0_X5]);
        let addrs_before = addrs.clone();
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA + 4 * t.thread_id as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(warp.active_path().pc(), 4);
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).fregs.read(6), Some(data_word(tid)), "thread {tid}");
        }
        assert_eq!(addrs, addrs_before);

        assert_illegal_and_unchanged(FSW_F6_0_X5, |_| SCRATCHPAD_BASE, Illegal::StoreConflict.with_culprit(1));

        let mut addrs = rom_of(&[FSW_F6_0_X5]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE + 4 * t.thread_id as u32);
            t.fregs.write(6, 0x3F80_0000);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(warp.active_path().pc(), 4);
    }

    #[test]
    fn subword_loads_extract_and_extend_bytes_and_halfwords() {
        // 0x807F_FE01 in little-endian: bytes [0x01, 0xFE, 0x7F, 0x80]
        let mut words = vec![0; DATA as usize / 4 + 1];
        words[0] = LB_X6_0_X5;
        words[1] = LBU_X6_0_X5;
        words[2] = LH_X6_0_X5;
        words[3] = LHU_X6_0_X5;
        words[DATA as usize / 4] = 0x807F_FE01;
        let mut addrs = rom_of(&words);
        let addrs_before = addrs.clone();

        let mut warp = Warp::new(0);
        // Byte loads at offsets 0, 1, 2, 3
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA + (t.thread_id % 4) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let expected_lb = [0x0000_0001u32, 0xFFFF_FFFE, 0x0000_007F, 0xFFFF_FF80];
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(expected_lb[tid % 4]), "lb thread {tid}");
        }

        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let expected_lbu = [0x01u32, 0xFE, 0x7F, 0x80];
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(expected_lbu[tid % 4]), "lbu thread {tid}");
        }

        // Halfword loads at offsets 0 and 2
        for t in warp.threads_mut() {
            t.xregs.write(5, DATA + 2 * (t.thread_id % 2) as u32);
        }
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let expected_lh = [0xFFFF_FE01u32, 0xFFFF_807F];
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(expected_lh[tid % 2]), "lh thread {tid}");
        }

        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let expected_lhu = [0xFE01u32, 0x807F];
        for tid in 0..THREADS_PER_WARP {
            assert_eq!(warp.thread(tid).xregs.read(6), Some(expected_lhu[tid % 2]), "lhu thread {tid}");
        }

        assert_eq!(warp.active_path().pc(), 16);
        assert_eq!(addrs, addrs_before);
    }

    #[test]
    fn loads_and_stores_take_negative_offsets() {
        use crate::test_code::{lb, lbu, lh, lhu, lw, sb, sh, sw};
        // x5 is 2 KiB past the thread's word, and x8 is at it.
        let mut addrs = rom_of(&[
            sw(6, 5, -2048),
            lw(7, 8, 0),
            lw(9, 5, -2048),
            lh(10, 5, -2046),
            lhu(11, 5, -2046),
            lb(12, 5, -2045),
            lbu(13, 5, -2045),
            sh(6, 5, -2046),
            lw(14, 8, 0),
            sb(6, 5, -2047),
            lw(15, 8, 0),
        ]);
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            let tid = t.thread_id as u32;
            t.xregs.write(5, SCRATCHPAD_BASE + 4 * tid + 2048);
            t.xregs.write(6, 0x807F_FE00 | tid);
            t.xregs.write(8, SCRATCHPAD_BASE + 4 * tid);
        }
        for _ in 0..11 {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
        }

        for tid in 0..THREADS_PER_WARP {
            let id = tid as u32;
            for (register, expected) in [
                (7, 0x807F_FE00 | id),
                (9, 0x807F_FE00 | id),
                (10, 0xFFFF_807F),
                (11, 0x0000_807F),
                (12, 0xFFFF_FF80),
                (13, 0x0000_0080),
                (14, 0xFE00_FE00 | id << 16 | id),
                (15, 0xFE00_0000 | id << 16 | id << 8 | id),
            ] {
                assert_eq!(warp.thread(tid).xregs.read(register), Some(expected), "x{register} of thread {tid}");
            }
        }
    }

    #[test]
    fn a_misaligned_lh_changes_nothing() {
        assert_illegal_and_unchanged(LH_X6_0_X5, |_| DATA + 1, Illegal::UnalignedAccess.with_culprit(0));
        assert_illegal_and_unchanged(LHU_X6_0_X5, |_| DATA + 3, Illegal::UnalignedAccess.with_culprit(0));
    }

    #[test]
    fn misaligned_branch_jal_and_jalr_targets_change_nothing() {
        // Branch: beq x0, x0, 2 (0x0000_0163), diverging bne x5, x0, 2 (0x0002_9163)
        // Jal: jal x1, 2 (0x0020_00EF)
        // Jalr: jalr x1, 2(x5) (0x0022_80E7)
        // The offender is the first thread that goes to the target; jal sends
        // them all, so it has none.
        for (instr, offender) in
            [(0x0000_0163u32, Some(0)), (0x0002_9163, Some(1)), (0x0020_00EF, None), (0x0022_80E7, Some(0))]
        {
            let mut addrs = rom_of(&[instr]);
            let addrs_before = addrs.clone();
            let mut warp = Warp::new(0);
            for t in warp.threads_mut() {
                t.xregs.write(5, if t.thread_id % 2 == 0 { 0 } else { 4 });
            }
            let warp_before = warp.clone();

            assert_eq!(
                warp.step(&mut addrs, &mut Signals::new()),
                Err(Violation { rule: Illegal::MisalignedInstructionAddress, culprit: offender }),
                "instr 0x{instr:08x}"
            );
            assert_eq!(warp, warp_before, "instr 0x{instr:08x}");
            assert_eq!(addrs, addrs_before, "instr 0x{instr:08x}");
        }
    }

    // Barriers, custom-0 (spec/BARRIERS.md §5), checked against the decoder in
    // `barrier_words_decode_as_written`.
    const BINIT_0_X5: u32 = 0x0002900B; // binit 0(x5)
    const BINIT_8_X5: u32 = 0x0082900B; // binit 8(x5)
    const BSYNC_0_X5: u32 = 0x0002A00B; // bsync 0(x5)
    const BSYNC_8_X5: u32 = 0x0082A00B; // bsync 8(x5)
    const BEQ_X6_X0_8: u32 = 0x00030463; // beq x6, x0, 8
    const ADDI_X7_X0_1: u32 = 0x00100393; // addi x7, x0, 1

    #[test]
    fn barrier_words_decode_as_written() {
        use control_unit::decode;
        use Instruction::{Addi, Beq, Binit, Bsync};
        assert_eq!(decode(BINIT_0_X5), Some(Binit { rs1: 5, imm: 0 }));
        assert_eq!(decode(BINIT_8_X5), Some(Binit { rs1: 5, imm: 8 }));
        assert_eq!(decode(BSYNC_0_X5), Some(Bsync { rs1: 5, imm: 0 }));
        assert_eq!(decode(BSYNC_8_X5), Some(Bsync { rs1: 5, imm: 8 }));
        assert_eq!(decode(BEQ_X6_X0_8), Some(Beq { rs1: 6, rs2: 0, imm: 8 }));
        assert_eq!(decode(ADDI_X7_X0_1), Some(Addi { rd: 7, rs1: 0, imm: 1 }));
    }

    /// The mask of the threads `keep` selects (spec/BARRIERS.md §1).
    fn mask(keep: impl Fn(usize) -> bool) -> u32 {
        (0..THREADS_PER_WARP).filter(|&t| keep(t)).fold(0, |m, t| m | 1 << t)
    }

    /// A warp running `code`, each thread holding the scratchpad's base in x5
    /// and its ID's parity in x6, so `beq x6, x0` sends the even threads,
    /// thread 0's, one way and the odd ones the other.
    fn barrier_warp(code: &[u32]) -> (Warp, AddressSpace) {
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, SCRATCHPAD_BASE);
            t.xregs.write(6, t.thread_id as u32 & 1);
        }
        (warp, rom_of(code))
    }

    fn blocked(warp: &Warp) -> Vec<(usize, u32)> {
        warp.blocked_paths().iter().map(|p| (p.leader_id(), p.pc())).collect()
    }

    /// *E* and *R* of the pair at the scratchpad's base, as memory holds them.
    fn pair(addrs: &AddressSpace) -> (u32, u32) {
        (addrs.read(SCRATCHPAD_BASE, 4).unwrap(), addrs.read(SCRATCHPAD_BASE + 4, 4).unwrap())
    }

    /// Steps `warp` and checks that the step is `expected` and changes nothing
    /// (CONTRACT.md §1, guarantee 2).
    fn assert_step_illegal(warp: &mut Warp, addrs: &mut AddressSpace, expected: impl Into<Violation>) {
        let (warp_before, addrs_before) = (warp.clone(), addrs.clone());
        assert_eq!(warp.step(addrs, &mut Signals::new()), Err(expected.into()));
        assert_eq!(*warp, warp_before);
        assert_eq!(*addrs, addrs_before);
    }

    #[test]
    fn binit_expects_the_active_path_and_is_one_write_of_the_pair() {
        // spec/BARRIERS.md §3; spec/RACES.md §2.
        let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5]);
        let step = eval(&warp, &addrs).unwrap();
        let all: Vec<usize> = (0..THREADS_PER_WARP).collect();
        assert_eq!(step.accesses(), [Access { thread_ids: all, address: SCRATCHPAD_BASE, size: 8, kind: AccessKind::Store }]);
        commit(&mut warp, step, &mut addrs);

        assert_eq!(pair(&addrs), (mask(|_| true), 0));
        assert_eq!(addrs.barrier(SCRATCHPAD_BASE).map(|b| b.owner), Some(0));
        assert_eq!(active(&warp), (0, 4));
    }

    #[test]
    fn bsync_by_every_expected_thread_releases_and_leaves_the_barrier_spent() {
        // spec/BARRIERS.md §4, §6.4, §6.5: the path continues, and a second
        // bsync without a binit is illegal.
        let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5, BSYNC_0_X5, BSYNC_0_X5]);
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        let step = eval(&warp, &addrs).unwrap();
        let all: Vec<usize> = (0..THREADS_PER_WARP).collect();
        assert_eq!(step.accesses(), [
            Access { thread_ids: all.clone(), address: SCRATCHPAD_BASE, size: 8, kind: AccessKind::Load },
            Access { thread_ids: all, address: SCRATCHPAD_BASE + 4, size: 4, kind: AccessKind::Store },
        ]);
        commit(&mut warp, step, &mut addrs);

        assert_eq!(pair(&addrs), (mask(|_| true), mask(|_| true)));
        assert_eq!(active(&warp), (0, 8));
        assert_eq!(warp.all_paths().count(), 1);
        assert_step_illegal(&mut warp, &mut addrs, Illegal::ThreadAlreadyArrived.with_culprit(0));
    }

    #[test]
    fn a_path_blocks_until_the_last_expected_thread_arrives() {
        if THREADS_PER_WARP < 2 {
            return;
        }
        // The even threads reach the bsync first and block; the odd ones
        // arrive one instruction later and release them
        // (spec/BARRIERS.md §4; spec/EXECUTION-MODEL.md §2).
        let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5, BEQ_X6_X0_8, ADDI_X7_X0_1, BSYNC_0_X5]);
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(active(&warp), (0, 12));
        assert_eq!(paused(&warp), [(1, 8)]);

        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(active(&warp), (1, 8));
        assert_eq!(paused(&warp), []);
        assert_eq!(blocked(&warp), [(0, 16)]);
        assert_eq!(pair(&addrs), (mask(|_| true), mask(|t| t % 2 == 0)));

        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        warp.step(&mut addrs, &mut Signals::new()).unwrap();
        assert_eq!(active(&warp), (0, 16));
        assert_eq!(warp.all_paths().count(), 1);
        let ids: Vec<usize> = warp.active_path().threads().map(|t| t.thread_id).collect();
        assert_eq!(ids, (0..THREADS_PER_WARP).collect::<Vec<_>>());
        assert_eq!(pair(&addrs), (mask(|_| true), mask(|_| true)));
    }

    #[test]
    fn releasing_a_path_blocked_at_another_bsync_is_illegal() {
        if THREADS_PER_WARP < 2 {
            return;
        }
        // spec/EXECUTION-MODEL.md §2: the even threads block at 12, and the
        // odd ones would release them from the bsync at 8.
        let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5, BEQ_X6_X0_8, BSYNC_0_X5, BSYNC_0_X5]);
        for _ in 0..3 {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
        }
        assert_eq!(active(&warp), (1, 8));
        assert_eq!(blocked(&warp), [(0, 16)]);
        assert_step_illegal(&mut warp, &mut addrs, Illegal::ReleaseAtDifferentInstructions);
    }

    #[test]
    fn a_bsync_that_blocks_with_no_paused_path_is_illegal() {
        if THREADS_PER_WARP < 2 {
            return;
        }
        // spec/EXECUTION-MODEL.md §2: the even threads block on the first
        // barrier, and the odd ones on the second, which expects every thread.
        let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5, BINIT_8_X5, BEQ_X6_X0_8, BSYNC_8_X5, BSYNC_0_X5]);
        for _ in 0..4 {
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
        }
        assert_eq!(active(&warp), (1, 12));
        assert_eq!(paused(&warp), []);
        assert_step_illegal(&mut warp, &mut addrs, Illegal::BlockWithNoPausedPath);
    }

    #[test]
    fn bsync_needs_a_barrier_of_its_warp_that_expects_its_threads() {
        // spec/BARRIERS.md §4, step 1.
        let init = |owner, expected| BarrierWrite::Init { address: SCRATCHPAD_BASE, owner, expected };
        let cases = [
            (None, Illegal::NoBarrier.into()),
            (Some(init(1, mask(|_| true))), Illegal::BarrierOfAnotherWarp.into()),
            (Some(init(0, mask(|t| t != LAST))), Illegal::UnexpectedThread.with_culprit(LAST)),
        ];
        for (write, expected) in cases {
            let (mut warp, mut addrs) = barrier_warp(&[BSYNC_0_X5]);
            if let Some(w) = write {
                addrs.commit_barrier_write(w);
            }
            assert_step_illegal(&mut warp, &mut addrs, expected);
        }
    }

    #[test]
    fn a_barrier_address_must_be_one_aligned_pair_a_store_may_write() {
        // spec/BARRIERS.md §1, for binit and bsync alike.
        let cases: [(fn(usize) -> u32, Illegal); 4] = [
            (|t| SCRATCHPAD_BASE + 8 * (t == LAST) as u32, Illegal::NonUniformOperand),
            (|_| SCRATCHPAD_BASE + 4, Illegal::UnalignedAccess),
            (|_| 0, Illegal::StoreToRom),
            (|_| SCRATCHPAD_BASE - 8, Illegal::UnmappedAddress),
        ];
        for instruction in [BINIT_0_X5, BSYNC_0_X5] {
            for (x5, expected) in cases {
                if expected == Illegal::NonUniformOperand && THREADS_PER_WARP < 2 {
                    continue;
                }
                let (mut warp, mut addrs) = barrier_warp(&[instruction]);
                for t in warp.threads_mut() {
                    t.xregs.write(5, x5(t.thread_id));
                }
                assert_step_illegal(&mut warp, &mut addrs, expected);
            }
        }
    }

    #[test]
    fn a_load_or_atomic_of_a_barrier_is_illegal() {
        // spec/BARRIERS.md §2: only bsync reads the pair.
        let cases = [
            (LW_X6_0_X5, Illegal::BarrierRead.with_culprit(0)),
            (WAMOADD_X7_X6_X5, Illegal::BarrierRead.into()), // one access for the path
        ];
        for (instruction, expected) in cases {
            let (mut warp, mut addrs) = barrier_warp(&[BINIT_0_X5, instruction]);
            warp.step(&mut addrs, &mut Signals::new()).unwrap();
            assert_step_illegal(&mut warp, &mut addrs, expected);
        }
    }

    // Signals (spec/ISA.md §4, spec/RACES.md §3.1).
    const SIG_X5: u32 = 0x0002D00B; // sig x5
    const WAIT_X5_X6: u32 = 0x0062905B; // wait x5, x6

    /// A warp whose thread `tid` holds `x5(tid)` and `x6(tid)`.
    fn warp_with_x5_x6(x5: impl Fn(usize) -> u32, x6: impl Fn(usize) -> u32) -> Warp {
        let mut warp = Warp::new(0);
        for t in warp.threads_mut() {
            t.xregs.write(5, x5(t.thread_id));
            t.xregs.write(6, x6(t.thread_id));
        }
        warp
    }

    #[test]
    fn signal_words_decode_as_written() {
        assert_eq!(control_unit::decode(SIG_X5), Some(Instruction::Sig { rs1: 5 }));
        assert_eq!(control_unit::decode(WAIT_X5_X6), Some(Instruction::Wait { rs1: 5, rs2: 6 }));
    }

    #[test]
    fn a_sig_adds_one_for_the_whole_path() {
        let mut addrs = rom_of(&[SIG_X5, SIG_X5]);
        let mut signals = Signals::new();
        let mut warp = warp_with_x5_x6(|_| 3, |_| 0);
        for count in 1..=2 {
            warp.step(&mut addrs, &mut signals).unwrap();
            assert_eq!(signals.count(3), count);
        }
        assert_eq!(warp.active_path().pc(), 8);
        assert_eq!(warp.active_path().size(), THREADS_PER_WARP);
    }

    #[test]
    fn a_wait_below_its_target_leaves_the_warp_waiting_after_it() {
        let mut addrs = rom_of(&[WAIT_X5_X6, SIG_X5]);
        let mut signals = Signals::new();
        let mut warp = warp_with_x5_x6(|_| 3, |_| 1);
        warp.step(&mut addrs, &mut signals).unwrap();
        assert!(warp.is_waiting(&signals));
        assert_eq!(warp.active_path().pc(), 4);

        // Another warp's sig ends the wait, and the next turn forgets it.
        signals.commit_sig(3);
        assert!(!warp.is_waiting(&signals));
        warp.step(&mut addrs, &mut signals).unwrap();
        assert_eq!(warp.waiting, None);
        assert_eq!(signals.count(3), 2);
    }

    #[test]
    fn a_wait_at_its_target_continues_at_once() {
        let mut addrs = rom_of(&[WAIT_X5_X6]);
        let mut signals = Signals::new();
        signals.commit_sig(3);
        let mut warp = warp_with_x5_x6(|_| 3, |_| 1);
        warp.step(&mut addrs, &mut signals).unwrap();
        assert_eq!(warp.waiting, None);
        assert_eq!(warp.active_path().pc(), 4);
    }

    #[test]
    #[should_panic(expected = "a warp that waits takes no turn")]
    fn a_waiting_warp_panics_if_it_is_given_a_turn() {
        let mut addrs = rom_of(&[WAIT_X5_X6, SIG_X5]);
        let mut signals = Signals::new();
        let mut warp = warp_with_x5_x6(|_| 3, |_| 1);
        warp.step(&mut addrs, &mut signals).unwrap();
        let _ = warp.step(&mut addrs, &mut signals);
    }

    #[test]
    fn an_illegal_sig_or_wait_changes_nothing() {
        use crate::geometry::{SIGNALS_PER_MACHINE, SIGNAL_COUNT_BITS};
        const NO_SIGNAL: u32 = SIGNALS_PER_MACHINE as u32;
        type Operand = fn(usize) -> u32;
        let last: Operand = |tid| (tid == LAST) as u32;
        let cases: [(u32, Operand, Operand, Illegal); 5] = [
            (SIG_X5, last, |_| 0, Illegal::NonUniformOperand),
            (WAIT_X5_X6, |_| 0, last, Illegal::NonUniformOperand),
            (SIG_X5, |_| NO_SIGNAL, |_| 0, Illegal::NoSuchSignal),
            (WAIT_X5_X6, |_| NO_SIGNAL, |_| 0, Illegal::NoSuchSignal),
            (WAIT_X5_X6, |_| 0, |_| u32::MAX, Illegal::UnreachableTarget),
        ];
        for (instruction, x5, x6, expected) in cases {
            if expected == Illegal::NonUniformOperand && THREADS_PER_WARP < 2 {
                continue;
            }
            if expected == Illegal::UnreachableTarget && SIGNAL_COUNT_BITS == 32 {
                continue;
            }
            let mut addrs = rom_of(&[instruction]);
            let mut signals = Signals::new();
            let mut warp = warp_with_x5_x6(x5, x6);
            let before = warp.clone();
            assert_eq!(warp.step(&mut addrs, &mut signals), Err(expected.into()), "{instruction:08x}");
            assert_eq!(warp, before);
            assert_eq!(signals, Signals::new());
        }

        // The registers are read before the operands are compared.
        for instruction in [SIG_X5, WAIT_X5_X6] {
            let mut addrs = rom_of(&[instruction]);
            let mut warp = Warp::new(0);
            let unwritten = Err(Illegal::UnwrittenRegister.with_culprit(0));
            assert_eq!(warp.step(&mut addrs, &mut Signals::new()), unwritten, "{instruction:08x}");
        }
    }

    #[test]
    fn a_sig_past_the_top_of_its_count_is_illegal() {
        let mut addrs = rom_of(&[SIG_X5]);
        let mut signals = Signals::new();
        for _ in 0..crate::signals::SIGNAL_COUNT_MAX {
            signals.commit_sig(3);
        }
        let at_top = signals.clone();
        let mut warp = warp_with_x5_x6(|_| 3, |_| 0);
        assert_eq!(warp.step(&mut addrs, &mut signals), Err(Illegal::SignalCountOverflow.into()));
        assert_eq!(signals, at_top);
    }

    // Transfers (spec/MEMORY.md §3). x5 holds the scratchpad address, x6 the
    // main-memory address and x7 the length, and x8 receives the handle.

    /// Warp `warp_id`, whose thread `tid` holds `operands(tid)` in x5 to x7.
    fn warp_with_operands(warp_id: usize, operands: impl Fn(usize) -> [u32; 3]) -> Warp {
        let mut warp = Warp::new(warp_id);
        for t in warp.threads_mut() {
            for (r, value) in (5..).zip(operands(t.thread_id)) {
                t.xregs.write(r, value);
            }
        }
        warp
    }

    /// The scratchpad's first words hold 1 to 4 and main memory's 10 to 40, and
    /// no other word of either has a value. The code is `instruction`.
    fn four_words_in_each(instruction: u32) -> (AddressSpace, MainMemory) {
        let (mut addrs, mut main_memory) = (rom_of(&[instruction]), MainMemory::default());
        for i in 0..4 {
            let store = addrs.eval_store(0, SCRATCHPAD_BASE + 4 * i, 4, i + 1).unwrap();
            addrs.commit_store(store);
            main_memory.write(4 * i, 10 * (i + 1));
        }
        (addrs, main_memory)
    }

    #[test]
    fn a_transfer_copies_its_block_and_gives_every_thread_its_handle() {
        // Two words, the scratchpad's second and third and main memory's last.
        let operands = [SCRATCHPAD_BASE + 4, 8, 8];
        for (instruction, kind, spad_after, main_after) in [
            (dma_get(8, 5, 6, 7), AccessKind::Store, [1, 30, 40, 4], [10, 20, 30, 40]),
            (dma_put(8, 5, 6, 7), AccessKind::Load, [1, 2, 3, 4], [10, 20, 2, 3]),
        ] {
            let (mut addrs, mut main_memory) = four_words_in_each(instruction);
            // The warp has issued a transfer before.
            let mut transfers = Transfers::default();
            transfers.commit_issue(1);
            let handle = transfers.eval_issue(1).unwrap();
            let mut warp = warp_with_operands(1, |_| operands);

            let step = warp.eval(&addrs, &main_memory, &Signals::new(), &transfers).unwrap();
            let all = (0..THREADS_PER_WARP).collect();
            assert_eq!(step.accesses(), [Access { thread_ids: all, address: operands[0], size: 8, kind }]);
            warp.commit(step, &mut addrs, &mut main_memory, &mut Signals::new(), &mut transfers);

            let offsets = [0, 4, 8, 12];
            assert_eq!(offsets.map(|offset| addrs.load(SCRATCHPAD_BASE + offset, 4).unwrap()), spad_after, "{kind:?}");
            assert_eq!(offsets.map(|address| main_memory.read(address).unwrap()), main_after, "{kind:?}");
            for tid in 0..THREADS_PER_WARP {
                assert_eq!(warp.thread(tid).xregs.read(8), Some(handle), "{kind:?}, thread {tid}");
            }
            assert_ne!(transfers.eval_issue(1), Ok(handle));
        }
    }

    #[test]
    fn a_transfer_that_breaks_a_rule_is_illegal() {
        const SPAD_END: u32 = SCRATCHPAD_BASE + SCRATCHPAD_SIZE as u32;
        const MAIN_END: u32 = MAIN_MEMORY_SIZE as u32;
        let (get, put) = (dma_get(8, 5, 6, 7), dma_put(8, 5, 6, 7));
        let outcome = |instruction, warp: Warp| {
            let (addrs, main_memory) = four_words_in_each(instruction);
            warp.eval(&addrs, &main_memory, &Signals::new(), &Transfers::default())
        };

        // spec/MEMORY.md §3.1. Each breaks one rule only.
        for (instruction, operands, expected) in [
            (get, [SCRATCHPAD_BASE + 2, 0, 4], Illegal::UnalignedAccess),
            (get, [SCRATCHPAD_BASE, 2, 4], Illegal::UnalignedAccess),
            (get, [SCRATCHPAD_BASE, 0, 0], Illegal::InvalidTransferLength),
            (get, [SCRATCHPAD_BASE, 0, 6], Illegal::InvalidTransferLength),
            (get, [SCRATCHPAD_BASE - 4, 0, 8], Illegal::TransferOutsideMemory),
            (get, [SPAD_END - 4, 0, 8], Illegal::TransferOutsideMemory),
            (put, [SCRATCHPAD_BASE, MAIN_END - 4, 8], Illegal::TransferOutsideMemory),
            // A load could read the code region.
            (put, [0, 0, 4], Illegal::TransferOutsideMemory),
            // Modulo 2^32, both blocks would end inside their memories.
            (get, [SCRATCHPAD_BASE + 8, 8, 0u32.wrapping_sub(4)], Illegal::TransferOutsideMemory),
            // Only the first word of the block that it reads has a value.
            (get, [SCRATCHPAD_BASE, 12, 8], Illegal::UnwrittenMemory),
            (put, [SCRATCHPAD_BASE + 12, 0, 8], Illegal::UnwrittenMemory),
        ] {
            let warp = warp_with_operands(0, |_| operands);
            assert_eq!(outcome(instruction, warp), Err(expected.into()), "{instruction:08x} {operands:x?}");
        }
        // The last words of a memory are still inside it.
        assert!(outcome(get, warp_with_operands(0, |_| [SPAD_END - 8, 0, 8])).is_ok());
        assert!(outcome(put, warp_with_operands(0, |_| [SCRATCHPAD_BASE, MAIN_END - 8, 8])).is_ok());

        // Every thread supplies the same three operands (§3.2).
        for differs in 0..3 {
            let operands = |tid| {
                let mut operands = [SCRATCHPAD_BASE, 0, 4];
                operands[differs] += 4 * (tid == LAST) as u32;
                operands
            };
            let warp = warp_with_operands(0, operands);
            assert_eq!(outcome(get, warp), Err(Illegal::NonUniformOperand.into()), "operand {differs}");
        }
        assert_eq!(outcome(get, Warp::new(0)), Err(Illegal::UnwrittenRegister.with_culprit(0)));
    }

    #[test]
    fn a_transfer_meets_a_barrier_as_its_warps_own_loads_and_stores_do() {
        // spec/BARRIERS.md §2. The barrier is warp 0's, and the block is the
        // second word of its pair.
        let (get, put) = (dma_get(8, 5, 6, 7), dma_put(8, 5, 6, 7));
        for (instruction, warp_id, spent, expected) in [
            (get, 0, false, Ok(None)),
            (get, 1, false, Err(Illegal::BarrierOfAnotherWarp.into())),
            (get, 1, true, Ok(None)),
            (put, 0, true, Err(Illegal::BarrierRead.into())),
        ] {
            let (mut addrs, mut main_memory) = four_words_in_each(instruction);
            addrs.commit_barrier_write(BarrierWrite::Init { address: SCRATCHPAD_BASE, owner: 0, expected: 1 });
            if spent {
                addrs.commit_barrier_write(BarrierWrite::Arrive { address: SCRATCHPAD_BASE, arrived: 1 });
            }
            let mut warp = warp_with_operands(warp_id, |_| [SCRATCHPAD_BASE + 4, 0, 4]);
            let mut transfers = Transfers::default();
            let outcome = warp.eval(&addrs, &main_memory, &Signals::new(), &transfers).map(|step| {
                warp.commit(step, &mut addrs, &mut main_memory, &mut Signals::new(), &mut transfers);
                addrs.barrier(SCRATCHPAD_BASE)
            });
            assert_eq!(outcome, expected, "{instruction:08x} of warp {warp_id}");
        }
    }
}
