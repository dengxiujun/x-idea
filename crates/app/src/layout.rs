pub const PROJECT_WIDTH_MIN: u16 = 220;
pub const PROJECT_WIDTH_MAX: u16 = 600;
pub const BOTTOM_HEIGHT_MIN: u16 = 100;
pub const BOTTOM_HEIGHT_MAX: u16 = 480;
pub const GIT_CHANGES_WIDTH_DEFAULT: u16 = 300;
pub const GIT_CHANGES_WIDTH_MIN: u16 = 180;
pub const GIT_CHANGES_WIDTH_MAX: u16 = 700;
pub const SETTINGS_DIALOG_DEFAULT_WIDTH: f32 = 830.;
pub const SETTINGS_DIALOG_DEFAULT_HEIGHT: f32 = 620.;
pub const SETTINGS_DIALOG_MIN_WIDTH: f32 = 640.;
pub const SETTINGS_DIALOG_MIN_HEIGHT: f32 = 420.;
pub const SETTINGS_DIALOG_MARGIN: f32 = 20.;

pub fn clamp_project_width(value: u16) -> u16 {
    value.clamp(PROJECT_WIDTH_MIN, PROJECT_WIDTH_MAX)
}

pub fn clamp_bottom_height(value: u16) -> u16 {
    value.clamp(BOTTOM_HEIGHT_MIN, BOTTOM_HEIGHT_MAX)
}

pub fn clamp_git_changes_width(value: u16) -> u16 {
    value.clamp(GIT_CHANGES_WIDTH_MIN, GIT_CHANGES_WIDTH_MAX)
}

pub fn clamp_settings_dialog_size(
    width: f32,
    height: f32,
    available_width: f32,
    available_height: f32,
) -> (f32, f32) {
    let max_width = (available_width - SETTINGS_DIALOG_MARGIN * 2.).max(1.);
    let max_height = (available_height - SETTINGS_DIALOG_MARGIN * 2.).max(1.);
    let min_width = SETTINGS_DIALOG_MIN_WIDTH.min(max_width);
    let min_height = SETTINGS_DIALOG_MIN_HEIGHT.min(max_height);
    (
        width.clamp(min_width, max_width),
        height.clamp(min_height, max_height),
    )
}

pub fn resize_centered_settings_dialog(
    width: f32,
    height: f32,
    pointer_delta_x: f32,
    pointer_delta_y: f32,
    resize_width: bool,
    resize_height: bool,
    available_width: f32,
    available_height: f32,
) -> (f32, f32) {
    let width = if resize_width {
        width + pointer_delta_x * 2.
    } else {
        width
    };
    let height = if resize_height {
        height + pointer_delta_y * 2.
    } else {
        height
    };
    clamp_settings_dialog_size(width, height, available_width, available_height)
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

    #[test]
    fn git_changes_width_stays_in_supported_range() {
        assert_eq!(clamp_git_changes_width(0), GIT_CHANGES_WIDTH_MIN);
        assert_eq!(clamp_git_changes_width(300), 300);
        assert_eq!(clamp_git_changes_width(u16::MAX), GIT_CHANGES_WIDTH_MAX);
    }

    #[test]
    fn settings_dialog_respects_minimum_and_window_margin() {
        assert_eq!(
            clamp_settings_dialog_size(400., 300., 1_200., 900.),
            (SETTINGS_DIALOG_MIN_WIDTH, SETTINGS_DIALOG_MIN_HEIGHT)
        );
        assert_eq!(
            clamp_settings_dialog_size(1_500., 1_000., 1_200., 900.),
            (1_160., 860.)
        );
        assert_eq!(
            clamp_settings_dialog_size(830., 620., 500., 350.),
            (460., 310.)
        );
    }

    #[test]
    fn centered_resize_tracks_twice_the_pointer_delta() {
        assert_eq!(
            resize_centered_settings_dialog(830., 620., 10., 5., true, true, 1_400., 1_000.),
            (850., 630.)
        );
        assert_eq!(
            resize_centered_settings_dialog(830., 620., 10., 5., true, false, 1_400., 1_000.),
            (850., 620.)
        );
    }
}
