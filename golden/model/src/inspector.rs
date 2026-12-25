//! Read-only views of a `Machine`.
//!
//! An inspection takes the machine by value (`Inspector::new`), so it cannot
//! step while anyone is looking at it. Every inspector shares it through one
//! `Rc`, and `close` hands it back only from the last inspector alive. That
//! includes the inspectors an iterator holds, and the iterator itself.
//!
//! Every iterator yields in ID order, never in the order of the model's
//! internal vectors, which depends on scheduling (CONTRACT.md §1, guarantee 1).

use std::rc::Rc;

use crate::{
    geometry::{THREADS_PER_WARP, WARPS_PER_MACHINE}, illegal::Illegal, machine::Machine, path::Path, thread::Thread, warp::Warp,
};

#[derive(Debug, Clone)]
pub struct Inspector {
    machine: Rc<Machine>,
}

impl Inspector {
    pub fn new(machine: Machine) -> Self {
        Self { machine: Rc::new(machine) }
    }

    /// The machine back, or `None` while another inspector of it is alive.
    pub fn close(self) -> Option<Machine> {
        Rc::into_inner(self.machine)
    }

    pub fn warp(&self, warp_id: usize) -> WarpInspector {
        WarpInspector::new(self.machine.clone(), warp_id)
    }

    pub fn warps(&self) -> impl Iterator<Item = WarpInspector> + use<> {
        let machine = self.machine.clone();
        (0..WARPS_PER_MACHINE).map(move |wid| WarpInspector::new(machine.clone(), wid))
    }

    /// The word at `address`, barrier words included, or `None` if a byte of
    /// it has no value (spec/MEMORY.md §2, "Initial contents"), as
    /// [`ThreadInspector::xreg`] gives `None` for an unwritten register.
    ///
    /// Panics: if `address` is unaligned or unmapped.
    pub fn load_word(&self, address: u32) -> Option<u32> {
        if !address.is_multiple_of(4) {
            panic!("Error in inspector!")
        }
        self.load(address, 4)
    }

    /// The byte at `address`, as [`Inspector::load_word`] gives a word.
    ///
    /// Panics: if `address` is unmapped.
    pub fn load_byte(&self, address: u32) -> Option<u8> {
        self.load(address, 1).map(|value| value as u8)
    }

    fn load(&self, address: u32, size: u32) -> Option<u32> {
        match self.machine.address_space().read(address, size) {
            Ok(value) => Some(value),
            Err(Illegal::UnwrittenMemory | Illegal::LoadPastImageEnd) => None,
            Err(e) => panic!("Error in inspector! {e:?}"),
        }
    }

    /// Each word of main memory that has a value, with its address, in order of
    /// address.
    pub fn main_memory_words(&self) -> impl Iterator<Item = (u32, u32)> {
        self.machine.main_memory().words()
    }

    /// The count of signal `id` (spec/RACES.md §3.1).
    ///
    /// Panics: if there is no such signal.
    pub fn signal_count(&self, id: usize) -> u32 {
        self.machine.signals().count(id)
    }
}

#[derive(Debug, Clone)]
pub struct WarpInspector {
    machine: Rc<Machine>,
    warp_id: usize,
}

impl WarpInspector {
    fn new(machine: Rc<Machine>, warp_id: usize) -> Self {
        assert!(warp_id < WARPS_PER_MACHINE, "Invalid warp ID!");
        Self { machine, warp_id }
    }

    fn get(&self) -> &Warp {
        self.machine.warp(self.warp_id)
    }

    /// The machine back, or `None` while another inspector of it is alive.
    pub fn close(self) -> Option<Machine> {
        Rc::into_inner(self.machine)
    }

    pub fn warp_id(&self) -> usize {
        self.warp_id
    }

    pub fn machine(&self) -> Inspector {
        Inspector { machine: self.machine.clone() }
    }

    pub fn thread(&self, thread_id: usize) -> ThreadInspector {
        ThreadInspector::new(self.machine.clone(), self.warp_id, thread_id)
    }

    pub fn threads(&self) -> impl Iterator<Item = ThreadInspector> + use<> {
        let machine = self.machine.clone();
        let warp_id = self.warp_id;
        (0..THREADS_PER_WARP).map(move |tid| ThreadInspector::new(machine.clone(), warp_id, tid))
    }

    /// The path that holds thread `thread_id`.
    pub fn path(&self, thread_id: usize) -> PathInspector {
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");
        PathInspector::of(self.machine.clone(), self.warp_id, self.get().path(thread_id))
    }

    /// Every path of the warp, in order of leader thread ID.
    pub fn paths(&self) -> impl Iterator<Item = PathInspector> + use<> {
        let machine = self.machine.clone();
        let warp_id = self.warp_id;
        (0..THREADS_PER_WARP)
            .filter(move |&tid| machine.warp(warp_id).path(tid).leader_id() == tid)
            .map({
                let machine = self.machine.clone();
                move |tid| PathInspector { machine: machine.clone(), warp_id, leader_thread_id: tid }
            })
    }

    pub fn active_path(&self) -> PathInspector {
        PathInspector::of(self.machine.clone(), self.warp_id, self.get().active_path())
    }
}

/// A path, named by its leader. The machine cannot step during an inspection,
/// so the leader names the same path for as long as the inspector lives, and
/// two inspectors of one path hold the same key.
#[derive(Debug, Clone)]
pub struct PathInspector {
    machine: Rc<Machine>,
    warp_id: usize,
    leader_thread_id: usize,
}

impl PathInspector {
    fn of(machine: Rc<Machine>, warp_id: usize, path: &Path) -> Self {
        let leader_thread_id = path.leader_id();
        Self { machine, warp_id, leader_thread_id }
    }

    fn get(&self) -> &Path {
        self.machine.warp(self.warp_id).path(self.leader_thread_id)
    }

    /// The machine back, or `None` while another inspector of it is alive.
    pub fn close(self) -> Option<Machine> {
        Rc::into_inner(self.machine)
    }

    pub fn warp_id(&self) -> usize {
        self.warp_id
    }

    pub fn leader_thread_id(&self) -> usize {
        self.leader_thread_id
    }

    pub fn pc(&self) -> u32 {
        self.get().pc()
    }

    pub fn size(&self) -> usize {
        self.get().size()
    }

    pub fn is_active(&self) -> bool {
        self.machine.warp(self.warp_id).active_path().leader_id() == self.leader_thread_id
    }

    pub fn has_thread(&self, thread_id: usize) -> bool {
        self.get().has_thread(thread_id)
    }

    /// The path's thread IDs, ascending.
    pub fn thread_ids(&self) -> impl Iterator<Item = usize> + use<> {
        let machine = self.machine.clone();
        let warp_id = self.warp_id;
        let leader_thread_id = self.leader_thread_id;
        (0..THREADS_PER_WARP)
            .filter(move |&tid| machine.warp(warp_id).path(leader_thread_id).has_thread(tid))
    }

    /// The path's threads, in ascending thread ID.
    pub fn threads(&self) -> impl Iterator<Item = ThreadInspector> + use<> {
        let machine = self.machine.clone();
        let warp_id = self.warp_id;
        self.thread_ids().map(move |tid| ThreadInspector::new(machine.clone(), warp_id, tid))
    }

    pub fn leader(&self) -> ThreadInspector {
        ThreadInspector::new(self.machine.clone(), self.warp_id, self.leader_thread_id)
    }

    pub fn warp(&self) -> WarpInspector {
        WarpInspector::new(self.machine.clone(), self.warp_id)
    }

    pub fn machine(&self) -> Inspector {
        Inspector { machine: self.machine.clone() }
    }
}

#[derive(Debug, Clone)]
pub struct ThreadInspector {
    machine: Rc<Machine>,
    warp_id: usize,
    thread_id: usize,
}

impl ThreadInspector {
    fn new(machine: Rc<Machine>, warp_id: usize, thread_id: usize) -> Self {
        assert!(warp_id < WARPS_PER_MACHINE, "Invalid warp ID!");
        assert!(thread_id < THREADS_PER_WARP, "Invalid thread ID!");
        Self { machine, warp_id, thread_id }
    }

    fn get(&self) -> &Thread {
        self.machine.warp(self.warp_id).thread(self.thread_id)
    }

    /// The machine back, or `None` while another inspector of it is alive.
    pub fn close(self) -> Option<Machine> {
        Rc::into_inner(self.machine)
    }

    pub fn warp_id(&self) -> usize {
        self.warp_id
    }

    pub fn thread_id(&self) -> usize {
        self.thread_id
    }

    /// The thread's PC, which is its path's: the threads of a path share one.
    pub fn pc(&self) -> u32 {
        self.machine.warp(self.warp_id).path(self.thread_id).pc()
    }

    /// The value of xr, or `None` if the thread has not written it.
    pub fn xreg(&self, r: u8) -> Option<u32> {
        self.get().xregs.read(r)
    }

    /// The value of fr, or `None` if the thread has not written it.
    pub fn freg(&self, r: u8) -> Option<u32> {
        self.get().fregs.read(r)
    }

    /// The thread's `fflags`, or `None` if it has not written them.
    pub fn fflags(&self) -> Option<u8> {
        self.get().fflags()
    }

    pub fn path(&self) -> PathInspector {
        PathInspector::of(
            self.machine.clone(),
            self.warp_id,
            self.machine.warp(self.warp_id).path(self.thread_id),
        )
    }

    pub fn warp(&self) -> WarpInspector {
        WarpInspector::new(self.machine.clone(), self.warp_id)
    }

    pub fn machine(&self) -> Inspector {
        Inspector { machine: self.machine.clone() }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::address_space::{AddressSpace, ROM_SIZE};
    use crate::geometry::SCRATCHPAD_BASE;

    // The first and the last warp and thread, so the tests hold for any geometry.
    const LAST_WARP: usize = WARPS_PER_MACHINE - 1;
    const LAST_THREAD: usize = THREADS_PER_WARP - 1;

    /// Enough instructions for each warp in every test here.
    const BUDGET: u64 = 10;

    const ADDI_X7_X0_5: u32 = 0x00500393; // addi x7, x0, 5
    const BNE_X5_X0_12: u32 = 0x00029663; // bne x5, x0, 12

    /// A ROM holding `words` from address 0.
    fn rom_of(words: &[u32]) -> AddressSpace {
        let mut rom = [0; ROM_SIZE];
        for (i, w) in words.iter().enumerate() {
            rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        AddressSpace::new(Rc::new(rom))
    }

    #[test]
    fn close_returns_the_machine_unchanged() {
        let machine = Machine::new(rom_of(&[ADDI_X7_X0_5]), BUDGET);
        Inspector::new(machine.clone()).close().unwrap().assert_same_state(&machine);
    }

    #[test]
    fn close_returns_none_while_another_inspector_lives() {
        let machine = Machine::new(rom_of(&[ADDI_X7_X0_5]), BUDGET);
        let inspector = Inspector::new(machine.clone());
        let thread = inspector.warp(LAST_WARP).thread(LAST_THREAD);

        assert!(inspector.close().is_none());
        thread.close().unwrap().assert_same_state(&machine);
    }

    #[test]
    fn an_iterator_keeps_the_machine_open() {
        let machine = Machine::new(rom_of(&[ADDI_X7_X0_5]), BUDGET);
        let inspector = Inspector::new(machine.clone());
        let threads = inspector.warp(0).threads();
        let again = inspector.clone();

        assert!(inspector.close().is_none());
        drop(threads);
        again.close().unwrap().assert_same_state(&machine);
    }

    #[test]
    fn thread_reads_registers_and_pc() {
        let mut machine = Machine::new(rom_of(&[ADDI_X7_X0_5]), BUDGET);
        machine.step_all().unwrap();
        let inspector = Inspector::new(machine);

        for warp in inspector.warps() {
            for thread in warp.threads() {
                let at = (warp.warp_id(), thread.thread_id());
                assert_eq!(thread.xreg(0), Some(0), "{at:?}");
                assert_eq!(thread.xreg(7), Some(5), "{at:?}");
                assert_eq!(thread.pc(), 4, "{at:?}");
            }
        }
    }

    #[test]
    fn warps_and_threads_come_in_id_order() {
        let inspector = Inspector::new(Machine::new(rom_of(&[]), BUDGET));
        let wids: Vec<_> = inspector.warps().map(|w| w.warp_id()).collect();
        assert_eq!(wids, (0..WARPS_PER_MACHINE).collect::<Vec<_>>());
        let tids: Vec<_> = inspector.warp(LAST_WARP).threads().map(|t| t.thread_id()).collect();
        assert_eq!(tids, (0..THREADS_PER_WARP).collect::<Vec<_>>());
    }

    #[test]
    fn paths_split_by_branch_are_seen_in_leader_order() {
        // Only the last warp's threads disagree on the branch.
        let mut machine = Machine::new(rom_of(&[BNE_X5_X0_12]), BUDGET);
        for wid in 0..WARPS_PER_MACHINE {
            for t in machine.warp_mut(wid).threads_mut() {
                let x5 = if wid == LAST_WARP { t.thread_id % 2 } else { 0 };
                t.xregs.write(5, x5 as u32);
            }
        }
        machine.step_all().unwrap();
        let inspector = Inspector::new(machine);
        let warp = inspector.warp(LAST_WARP);

        let paths: Vec<_> = warp.paths().collect();
        let leaders: Vec<_> = paths.iter().map(|p| p.leader_thread_id()).collect();
        assert_eq!(leaders, (0..THREADS_PER_WARP.min(2)).collect::<Vec<_>>());

        for p in &paths {
            let parity = p.leader_thread_id();
            let expected: Vec<_> = (0..THREADS_PER_WARP).filter(|t| t % 2 == parity).collect();
            assert_eq!(p.thread_ids().collect::<Vec<_>>(), expected);
            assert_eq!(p.size(), expected.len());
            assert_eq!(p.pc(), if parity == 1 { 12 } else { 4 });
            assert_eq!(p.leader().thread_id(), parity);
        }

        for t in warp.threads() {
            assert_eq!(t.path().leader_thread_id(), t.thread_id() % 2, "thread {}", t.thread_id());
            assert_eq!(t.pc(), t.path().pc(), "thread {}", t.thread_id());
        }

        let active: Vec<_> = paths.iter().filter(|p| p.is_active()).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].leader_thread_id(), warp.active_path().leader_thread_id());
        // The part holding the leader stays active (spec/EXECUTION-MODEL.md §2).
        assert_eq!(active[0].leader_thread_id(), 0);

        // The other warps stepped without splitting.
        for w in inspector.warps().filter(|w| w.warp_id() != LAST_WARP) {
            assert_eq!(w.paths().count(), 1, "warp {}", w.warp_id());
            assert_eq!(w.active_path().pc(), 4, "warp {}", w.warp_id());
        }
    }

    #[test]
    fn navigation_round_trips() {
        let inspector = Inspector::new(Machine::new(rom_of(&[]), BUDGET));
        let thread = inspector.warp(LAST_WARP).thread(LAST_THREAD).path().warp().machine()
            .warp(LAST_WARP).thread(LAST_THREAD);
        assert_eq!((thread.warp_id(), thread.thread_id()), (LAST_WARP, LAST_THREAD));

        let path = thread.path();
        assert!(path.has_thread(LAST_THREAD));
        assert_eq!(path.warp().warp_id(), LAST_WARP);
        assert_eq!(path.leader().path().leader_thread_id(), path.leader_thread_id());
        assert_eq!(thread.warp().path(LAST_THREAD).leader_thread_id(), path.leader_thread_id());
    }

    #[test]
    fn load_word_reads_the_rom() {
        let inspector = Inspector::new(Machine::new(rom_of(&[ADDI_X7_X0_5, 0x1234_5678]), BUDGET));
        assert_eq!(inspector.load_word(0), Some(ADDI_X7_X0_5));
        assert_eq!(inspector.load_word(4), Some(0x1234_5678));
    }

    #[test]
    fn load_word_is_none_until_every_byte_is_written() {
        let mut address_space = rom_of(&[]);
        let store = address_space.eval_store(0, SCRATCHPAD_BASE + 4, 1, 0xAB).unwrap();
        address_space.commit_store(store);
        let store = address_space.eval_store(0, SCRATCHPAD_BASE + 8, 4, 0x1234_5678).unwrap();
        address_space.commit_store(store);
        let inspector = Inspector::new(Machine::new(address_space, BUDGET));

        assert_eq!(inspector.load_word(SCRATCHPAD_BASE), None);
        assert_eq!(inspector.load_word(SCRATCHPAD_BASE + 4), None);
        assert_eq!(inspector.load_word(SCRATCHPAD_BASE + 8), Some(0x1234_5678));
    }

    #[test]
    #[should_panic(expected = "Error in inspector!")]
    fn load_word_panics_on_unaligned_address() {
        let inspector = Inspector::new(Machine::new(rom_of(&[ADDI_X7_X0_5]), BUDGET));
        inspector.load_word(1);
    }
}
