use crate::{geometry::THREADS_PER_WARP, illegal::Illegal, int_utils::extract_alignment, thread::Thread};

// A barrier holds each set of threads as a mask in one word, bit t for thread
// t (spec/BARRIERS.md §1, §6.6).
const _: () = assert!(THREADS_PER_WARP <= 32, "a barrier's masks are one word each");

/// How a path splits after an instruction: by its threads' next PCs
/// (CONTRACT.md §2, "Execution"). [`Path::eval_split`] computes it without
/// changing the path, and [`Path::commit_split`] applies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    /// The PC of the path the split was computed from.
    pc: u32,
    /// One part per distinct next PC, with the IDs of its threads, ordered by
    /// the lowest ID in each.
    parts: Vec<(u32, Vec<usize>)>,
}

impl Split {
    /// The next PC of each part. No two are equal.
    pub fn pcs(&self) -> impl DoubleEndedIterator<Item = u32> {
        self.parts.iter().map(|&(pc, _)| pc)
    }

    /// The next PC of the part that holds thread `thread_id`.
    pub fn pc_of(&self, thread_id: usize) -> u32 {
        self.parts.iter()
            .find(|(_, ids)| ids.contains(&thread_id))
            .map(|&(pc, _)| pc)
            .expect("a split covers every thread of its path")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    threads: Vec<Box<Thread>>,
    pc: u32,
}

// PC getter/setter
impl Path {
    /// Returns pc value of this path
    pub fn pc(&self) -> u32 {
        self.pc
    }

    /// Adds the pc value of this path and pc_inc, returning Err(Illegal::MisalignedInstructionAddress) if misaligned.
    pub fn pc_plus(&self, pc_inc: u32) -> Result<u32, Illegal> {
        let (pc, align) = extract_alignment(self.pc.wrapping_add(pc_inc));
        if align != 0 {
            Err(Illegal::MisalignedInstructionAddress)
        } else {
            Ok(pc)
        }
    }

    /// Attempts to set the pc value of this path, panics if misaligned
    pub fn set_pc(&mut self, pc: u32) {
        let (pc_align, align) = extract_alignment(pc);
        if align != 0 {
            panic!("Unaligned pc value: 0x{pc:X}")
        }
        self.pc = pc_align;
    }

    /// Attempts to increase the pc value of this path, panics if misaligned
    pub fn inc_pc(&mut self, pc_inc: u32) {
        self.pc = self.pc_plus(pc_inc).expect("Unaligned pc increment.");
    }
}

// Constructors
impl Path {
    pub fn empty(pc: u32) -> Self {
        debug_assert_eq!(pc % 4, 0, "Unaligned pc value: 0x{pc:X}");
        let tvec = Vec::with_capacity(THREADS_PER_WARP);
        Path {
            threads: tvec,
            pc
        }
    }

    pub fn new(pc: u32, mut threads: Vec<Box<Thread>>) -> Self {
        debug_assert_eq!(pc % 4, 0, "Unaligned pc value: 0x{pc:X}");
        threads.reserve_exact(THREADS_PER_WARP - threads.len());
        Path {
            threads,
            pc
        }
    }
}

// Splitting and merging
impl Path {
    /// Evaluates how this path splits when each thread goes to `next_pc`.
    pub fn eval_split(&self, next_pc: impl Fn(&Thread) -> u32) -> Split {
        assert!(!self.threads.is_empty(), "A path has at least one thread!");

        let mut parts: Vec<(u32, Vec<usize>)> = Vec::new();
        for t in self.threads() {
            let pc = next_pc(t);
            match parts.iter_mut().find(|(part_pc, _)| *part_pc == pc) {
                Some((_, ids)) => ids.push(t.thread_id),
                None => parts.push((pc, vec![t.thread_id])),
            }
        }
        parts.sort_by_key(|(_, ids)| ids.iter().min().copied());

        Split { pc: self.pc, parts }
    }

    /// Applies `split`, which [`Path::eval_split`] must have computed from this
    /// path as it is now. Returns one path per part, in the split's order, each
    /// at its next PC. Panics if a next PC is misaligned.
    pub fn commit_split(mut self, split: Split) -> Vec<Path> {
        debug_assert_eq!(self.pc, split.pc, "a split commits only to the path it was computed from");

        // Almost every instruction keeps the path whole.
        if let [(next_pc, ids)] = split.parts.as_slice() {
            debug_assert_eq!(self.size(), ids.len(), "a split covers every thread of its path");
            self.set_pc(*next_pc);
            return vec![self];
        }

        let mut paths = Vec::with_capacity(split.parts.len());
        for (next_pc, ids) in split.parts {
            let (threads, rest) = self.threads.into_iter().partition::<Vec<_>, _>(|t| ids.contains(&t.thread_id));
            debug_assert_eq!(threads.len(), ids.len(), "a split's threads are in its path");
            self.threads = rest;

            let mut path = Path::new(self.pc, threads);
            path.set_pc(next_pc);
            paths.push(path);
        }
        debug_assert!(self.threads.is_empty(), "a split covers every thread of its path");
        paths
    }
}

impl Path {
    /// `self` and `others` as one path at `self`'s PC, its threads in order
    /// of ID. Only `bsync` combines paths (spec/EXECUTION-MODEL.md §2).
    pub fn combine(mut self, others: Vec<Path>) -> Path {
        for other in others {
            self.threads.extend(other.threads);
        }
        self.threads.sort_by_key(|t| t.thread_id);
        self
    }
}

// Leader access
impl Path {
    /// The path's leader: its thread with the lowest ID
    /// (spec/EXECUTION-MODEL.md §1).
    pub fn leader_id(&self) -> usize {
        let mut lowest_id = usize::MAX;
        for t in &self.threads {
            if t.thread_id < lowest_id {
                lowest_id = t.thread_id;
            }
        }
        debug_assert!(self.thread(lowest_id).is_some(), "Path::leader_id(&self) has returned a thread ID not found in the path!");
        lowest_id
    }

    pub fn leader(&self) -> &Thread {
        self.thread(self.leader_id()).unwrap()
    }

    pub fn leader_mut(&mut self) -> &mut Thread {
        self.thread_mut(self.leader_id()).unwrap()
    }
}

// Thread access
impl Path {
    pub fn size(&self) -> usize {
        self.threads.len()
    }

    pub fn has_thread(&self, thread_id: usize) -> bool {
        self.thread(thread_id).is_some()
    }

    pub fn thread(&self, thread_id: usize) -> Option<&Thread> {
        self.threads.iter().find(|t| t.thread_id == thread_id).map(Box::as_ref)
    }

    pub fn thread_mut(&mut self, thread_id: usize) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|t| t.thread_id == thread_id).map(Box::as_mut)
    }

    /// The path's threads, in the order it holds them. In a warp that is the order
    /// of ID, and [`Warp::eval`](crate::warp::Warp::eval) relies on it to find the
    /// first offender: a new warp's path has it, a split keeps it, and
    /// [`Path::combine`] restores it. [`Path::new`] takes the threads in any order.
    pub fn threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads.iter().map(Box::as_ref)
    }

    pub fn threads_mut(&mut self) -> impl Iterator<Item = &mut Thread> {
        self.threads.iter_mut().map(Box::as_mut)
    }

    /// The IDs of the path's threads, ascending.
    pub(crate) fn thread_ids(&self) -> Vec<usize> {
        let mut thread_ids: Vec<usize> = self.threads().map(|t| t.thread_id).collect();
        thread_ids.sort();
        thread_ids
    }

    /// The path's threads as a barrier's mask (spec/BARRIERS.md §1).
    pub(crate) fn thread_mask(&self) -> u32 {
        self.threads().fold(0, |mask, t| mask | 1 << t.thread_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path_of(pc: u32, thread_ids: &[usize]) -> Path {
        Path::new(pc, thread_ids.iter().map(|&tid| Box::new(Thread::new(tid))).collect())
    }

    /// The IDs in the order the path holds the threads, unlike [`Path::thread_ids`].
    fn ids_as_held(path: &Path) -> Vec<usize> {
        path.threads().map(|t| t.thread_id).collect()
    }

    /// Every thread ID of a warp, so the tests hold for any geometry.
    fn all_ids() -> Vec<usize> {
        (0..THREADS_PER_WARP).collect()
    }

    /// Up to three next PCs, descending in thread ID so that the order of the
    /// parts is not the order of the PCs.
    fn three_pcs(t: &Thread) -> u32 {
        0x40 - 4 * (t.thread_id % 3) as u32
    }

    #[test]
    fn a_split_makes_one_path_per_next_pc() {
        let path = path_of(0x10, &all_ids());
        let before = path.clone();
        let split = path.eval_split(three_pcs);
        assert_eq!(path, before);

        let paths = path.commit_split(split);
        assert_eq!(paths.len(), THREADS_PER_WARP.min(3));
        for (i, p) in paths.iter().enumerate() {
            assert_eq!(p.pc(), 0x40 - 4 * i as u32);
            assert_eq!(ids_as_held(p), (i..THREADS_PER_WARP).step_by(3).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_split_with_one_next_pc_keeps_the_path_whole() {
        let path = path_of(0x10, &all_ids());
        let split = path.eval_split(|_| 0x20);
        assert_eq!(path.commit_split(split), [path_of(0x20, &all_ids())]);
    }

    #[test]
    fn the_order_of_the_parts_does_not_depend_on_the_order_of_the_threads() {
        let reversed: Vec<usize> = all_ids().into_iter().rev().collect();
        assert_eq!(
            path_of(0x10, &reversed).eval_split(three_pcs).pcs().collect::<Vec<_>>(),
            path_of(0x10, &all_ids()).eval_split(three_pcs).pcs().collect::<Vec<_>>(),
        );
    }
}
