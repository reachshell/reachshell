//! What differs between operating systems: how a session process is detached.

#[cfg(any(windows, test))]
mod breakaway;
#[cfg(any(windows, test))]
mod command_line;
#[cfg(windows)]
// `unsafe`: stable Rust cannot name the handles a child inherits.
#[allow(unsafe_code)]
mod handle_list;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Detached, spawn_detached};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Detached, spawn_detached};

/// What a process started by [`spawn_detached`] is given, for the tests of each
/// system. This test program is run twice more: once to call the function, in a
/// process of its own, because the call marks the descriptors of the whole process
/// and a test cannot set variables of its own; and once as what that starts.
#[cfg(test)]
mod what_it_gets {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::io::AsyncReadExt as _;

    use super::spawn_detached;
    use crate::start::Withheld;

    const WITHHELD_NAME: &str = "TEST_WITHHELD_NAME";
    const WITHHELD_PREFIX: &str = "TEST_WITHHELD_PREFIX";
    const DIRECTORY: &str = "TEST_DIRECTORY";

    const A_VARIABLE: &str = "it has the variable ";
    const ITS_DIRECTORY: &str = "its directory is ";

    pub(super) struct Got {
        variables: Vec<String>,
        pub(super) directory: PathBuf,
    }

    impl Got {
        /// In whatever case: on Windows `PATH` is `Path`.
        pub(super) fn variable(&self, name: &str) -> bool {
            self.variables
                .iter()
                .any(|variable| variable.eq_ignore_ascii_case(name))
        }
    }

    /// The arguments that make this program run `test` of this module alone.
    fn alone(test: &str) -> [String; 3] {
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::{test}");
        ["--exact".to_owned(), test, "--nocapture".to_owned()]
    }

    /// What a process gets whose caller works in `from` and has `variables`
    /// beside its usual ones.
    pub(super) async fn what_it_gets(
        withheld: Withheld<'_>,
        variables: &[&str],
        from: &Path,
        directory: Option<&Path>,
    ) -> Got {
        let mut caller = tokio::process::Command::new(std::env::current_exe().unwrap());
        caller
            .args(alone("calls_as_it_is_told"))
            .current_dir(from)
            .envs(variables.iter().map(|name| (name, "made up")))
            .kill_on_drop(true);
        match withheld {
            Withheld::Name(name) => caller.env(WITHHELD_NAME, name),
            Withheld::Prefix(prefix) => caller.env(WITHHELD_PREFIX, prefix),
        };
        if let Some(directory) = directory {
            caller.env(DIRECTORY, directory);
        }
        let patience = Duration::from_secs(60);
        let ended = tokio::time::timeout(patience, caller.output()).await;
        let ended = ended.expect("it goes on").unwrap();
        assert!(ended.status.success(), "{ended:?}");
        let said = String::from_utf8(ended.stdout).unwrap();
        let after = |start: &'static str| said.lines().filter_map(move |l| l.strip_prefix(start));
        Got {
            variables: after(A_VARIABLE).map(str::to_owned).collect(),
            directory: after(ITS_DIRECTORY).next().expect("a directory").into(),
        }
    }

    /// Not a test of its own: the caller.
    #[tokio::test]
    async fn calls_as_it_is_told() {
        let told = |name| std::env::var(name).ok();
        let (name, prefix) = (told(WITHHELD_NAME), told(WITHHELD_PREFIX));
        let withheld = match (&name, &prefix) {
            (Some(name), _) => Withheld::Name(name),
            (_, Some(prefix)) => Withheld::Prefix(prefix),
            (None, None) => return,
        };
        let program = std::env::current_exe().unwrap();
        let arguments = alone("says_what_it_got").map(Into::into);
        let directory = std::env::var_os(DIRECTORY).map(PathBuf::from);
        let mut child =
            spawn_detached(&program, &arguments, withheld, &[], directory.as_deref()).unwrap();
        let mut said = String::new();
        let mut output = child.output.take().unwrap();
        output.read_to_string(&mut said).await.unwrap();
        println!("{said}");
    }

    /// Not a test of its own: the process that is started. It says no value.
    #[test]
    fn says_what_it_got() {
        // The line that names the test is not ended yet.
        println!();
        for (name, _) in std::env::vars_os() {
            println!("{A_VARIABLE}{}", name.to_string_lossy());
        }
        let directory = std::env::current_dir().unwrap();
        println!("{ITS_DIRECTORY}{}", directory.display());
    }
}
