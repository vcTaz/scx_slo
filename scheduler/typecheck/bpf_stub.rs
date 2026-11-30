// Stand-in for the generated src/bpf.rs: same public signatures as
// scx_rustland_core v1.1.4 assets/bpf.rs, no BPF. Used by typecheck.sh only.
mod bpf {
    // Mirrors scx_rustland_core v1.1.4 assets/bpf.rs signatures.
    #![allow(dead_code, unused_variables)]
    use std::mem::MaybeUninit;
    use anyhow::Result;
    use libbpf_rs::OpenObject;
    use scx_utils::UserExitInfo;
    pub const RL_CPU_ANY: i32 = -1;
    pub struct QueuedTask { pub pid: i32, pub cpu: i32, pub nr_cpus_allowed: u64, pub flags: u64, pub enq_cnt: u64 }
    pub struct DispatchedTask { pub pid: i32, pub cpu: i32, pub flags: u64, pub slice_ns: u64, pub vtime: u64, pub enq_cnt: u64 }
    impl DispatchedTask { pub fn new(t: &QueuedTask) -> Self { Self { pid: t.pid, cpu: t.cpu, flags: t.flags, slice_ns: 0, vtime: 0, enq_cnt: t.enq_cnt } } }
    pub struct BpfScheduler<'cb> { o: &'cb mut MaybeUninit<OpenObject>, c: u64 }
    impl<'cb> BpfScheduler<'cb> {
        #[allow(clippy::too_many_arguments)]
        pub fn init(open_object: &'cb mut MaybeUninit<OpenObject>, open_opts: Option<libbpf_rs::BpfObjectOpenOpts>, exit_dump_len: u32, partial: bool, debug: bool, builtin_idle: bool, numa_local: bool, slice_ns: u64, name: &str) -> Result<Self> { Ok(Self { o: open_object, c: 0 }) }
        pub fn notify_complete(&mut self, nr_pending: u64) {}
        pub fn nr_queued_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_scheduled_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_user_dispatches_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_kernel_dispatches_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_cancel_dispatches_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_bounce_dispatches_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_failed_dispatches_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn nr_sched_congested_mut(&mut self) -> &mut u64 { &mut self.c }
        pub fn select_cpu(&mut self, pid: i32, cpu: i32, flags: u64) -> i32 { -1 }
        pub fn dequeue_task(&mut self) -> Result<Option<QueuedTask>, i32> { Ok(None) }
        pub fn dispatch_task(&mut self, task: &DispatchedTask) -> Result<(), libbpf_rs::Error> { Ok(()) }
        pub fn exited(&mut self) -> bool { true }
        pub fn shutdown_and_report(&mut self) -> Result<UserExitInfo> { Ok(UserExitInfo) }
    }
}
