pub struct UserExitInfo;
impl UserExitInfo { pub fn should_restart(&self) -> bool { false } }
pub mod libbpf_clap_opts {
    #[derive(Default)]
    pub struct LibbpfOpts;
    impl LibbpfOpts { pub fn into_bpf_open_opts(self) -> Option<libbpf_rs::BpfObjectOpenOpts> { None } }
}
