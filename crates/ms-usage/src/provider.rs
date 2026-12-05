use crate::{Availability, LimitWindow, Tool, UsageRecord};

pub trait Provider: Send {
    fn tool(&self) -> Tool;
    /// Re-reads whatever changed since the last call. Blocking IO.
    fn refresh(&mut self) -> Availability;
    fn records(&self) -> &[UsageRecord];
    fn limits(&self) -> Vec<LimitWindow> {
        Vec::new()
    }
}
