//! For the test `the_environment_does_not_change_the_renderer_setup`: prints how
//! the app sets up its renderer, where that is set up in code.

fn main() {
    println!("{}", reach_gui::testing::renderer_setup());
}
