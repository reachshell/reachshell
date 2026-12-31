//! The invite: what has to be in sight without scrolling.

use reach_app::Text;

use crate::draw::scripted::{every_screen, files_stay, invited, relay_fails};
use crate::draw::testing::{LANGUAGES, Window};

/// "Copy invite" is what the screen is for, and the line below it says what to do
/// with it. The warning stands above the invite.
#[test]
fn copy_invite_and_what_to_do_are_in_sight_on_every_invite() {
    let now = std::time::Instant::now();
    for language in LANGUAGES {
        let long = "/a/very/long/path with blanks".repeat(150);
        let mut everything = invited(language);
        files_stay(&mut everything, &long, now);
        relay_fails(&mut everything, now);
        let mut screens = every_screen(language);
        screens.retain(|(name, _)| name.starts_with("Invite, ready") || name.contains("copied"));
        screens.push(("with everything", everything));
        assert_eq!(screens.len(), 4);
        for (name, app) in screens {
            let window = Window::of_app(app);
            let copy = if name.contains("copied") {
                Text::Copied
            } else {
                Text::CopyInvite
            };
            for text in [
                copy,
                Text::InviteWhatToDo,
                Text::Warning,
                Text::WarningAbout,
            ] {
                let painted = window.text(text.in_language(language));
                let sight = painted.clip.intersect(Window::window_rect());
                assert!(sight.contains_rect(painted.rect), "{name}: {text:?}");
            }
            let warning = window.text(Text::Warning.in_language(language)).rect;
            let heading = window.text(Text::InviteHeading.in_language(language)).rect;
            assert!(warning.bottom() < heading.top());
        }
    }
}
