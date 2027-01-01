fn main() {
    #[cfg(windows)]
    stand_in::play();
    culler_image::helper_main()
}

/// What shell scripts do for the tests on other systems. The file `<program>.role`
/// says what this program is, if it is there.
#[cfg(windows)]
mod stand_in {
    use culler_image::{DecoderPool, Want};
    use std::io::{Read, Write};
    use std::time::Duration;

    pub fn play() {
        let program = std::env::current_exe().unwrap();
        if let Some(path) = std::env::args_os().nth(1) {
            // The app, with a helper that hangs.
            let _ = DecoderPool::new(program, 1).image(path.as_ref(), Want::Full);
            std::process::exit(0);
        }
        let Ok(role) = std::fs::read_to_string(program.with_added_extension("role")) else {
            return;
        };
        let answer: &[u8] = match role.as_str() {
            "helper" => {
                let pids = program.with_file_name("pids");
                let mut pids = std::fs::File::options()
                    .create(true)
                    .append(true)
                    .open(pids)
                    .unwrap();
                let line = format!("{}\n", std::process::id());
                pids.write_all(line.as_bytes()).unwrap();
                // SAFETY: this is the only thread so far.
                unsafe { std::env::set_var("CULLER_DECODER_TEST_COMMANDS", "1") };
                return;
            }
            "exit" => std::process::exit(0),
            "sleep" => b"",
            "text" => b"hello, this is not a reply at all\n",
            "long" => &[0xFF; 8],
            "zeros" => {
                std::io::copy(&mut std::io::repeat(0), &mut std::io::stdout()).unwrap();
                b""
            }
            _ => panic!("no such role: {role}"),
        };
        std::io::stdin().read_exact(&mut [0]).unwrap();
        std::io::stdout().write_all(answer).unwrap();
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }
}
