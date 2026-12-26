//! The application aeri launches can load the icons the component library draws. Without them a
//! ticked checkbox is a plain filled square, which no headless widget test can see.
//!
//! GPUI builds its macOS platform only on the main thread, where the standard harness runs no
//! test, so this target has none and answers for its one test itself. nextest lists a target's
//! tests with `--list`, then runs each by name.

#[path = "../src/launch.rs"]
mod launch;

use gpui_kit::assets::IconName;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.iter().any(|argument| argument == "--list") {
        if !arguments.iter().any(|argument| argument == "--ignored") {
            let listed = "the_icons_the_component_library_draws_are_registered: test\n";
            std::io::Write::write_all(&mut std::io::stdout(), listed.as_bytes())
                .expect("the list is read");
        }
        return;
    }
    launch::launch(gpui_kit::platform::headless(), |cx| {
        let mark = cx.asset_source().load(&IconName::Check.path());
        assert!(
            matches!(mark, Ok(Some(_))),
            "the check mark's file is not registered: {mark:?}"
        );
        // The run loop never returns on macOS.
        std::process::exit(0);
    });
    unreachable!("the application stopped before it started");
}
