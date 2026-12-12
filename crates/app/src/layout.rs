pub const PROJECT_WIDTH_MIN: u16 = 220;
pub const PROJECT_WIDTH_MAX: u16 = 600;
pub const BOTTOM_HEIGHT_MIN: u16 = 100;
pub const BOTTOM_HEIGHT_MAX: u16 = 480;

pub fn clamp_project_width(value: u16) -> u16 {
    value.clamp(PROJECT_WIDTH_MIN, PROJECT_WIDTH_MAX)
}

pub fn clamp_bottom_height(value: u16) -> u16 {
    value.clamp(BOTTOM_HEIGHT_MIN, BOTTOM_HEIGHT_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_width_stays_in_supported_range() {
        assert_eq!(clamp_project_width(0), PROJECT_WIDTH_MIN);
        assert_eq!(clamp_project_width(300), 300);
        assert_eq!(clamp_project_width(u16::MAX), PROJECT_WIDTH_MAX);
    }

    #[test]
    fn bottom_height_stays_in_supported_range() {
        assert_eq!(clamp_bottom_height(0), BOTTOM_HEIGHT_MIN);
        assert_eq!(clamp_bottom_height(180), 180);
        assert_eq!(clamp_bottom_height(u16::MAX), BOTTOM_HEIGHT_MAX);
    }
}
