#[derive(Clone, Default)]
pub enum RestartStrategy {
    #[default]
    OneForOne,
    OneForAll,
}
