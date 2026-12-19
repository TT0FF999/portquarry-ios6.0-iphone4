//! The host's battery, shown by the guest's status bar and reported through IOKit.

/// Whether the host is on its battery or on external power.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BatteryState {
    #[default]
    Unplugged,
    Charging,
    /// On external power with a full battery.
    Full,
}

/// The host's battery level and power source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostBattery {
    /// Percent, 0 to 100.
    pub level: u8,
    pub state: BatteryState,
}

impl Default for HostBattery {
    /// What the guest sees before the host reports anything: a full battery, unplugged.
    fn default() -> Self {
        Self { level: 100, state: BatteryState::Unplugged }
    }
}

impl HostBattery {
    pub fn new(level: u8, state: BatteryState) -> Self {
        Self { level: level.min(100), state }
    }

    pub(crate) fn external_power(self) -> bool {
        self.state != BatteryState::Unplugged
    }
}
