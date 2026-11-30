pub struct OpenObject;
#[derive(Debug)]
pub struct Error;
impl std::fmt::Display for Error { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "e") } }
impl std::error::Error for Error {}
pub fn num_possible_cpus() -> Result<usize, Error> { Ok(8) }
pub struct BpfObjectOpenOpts;
