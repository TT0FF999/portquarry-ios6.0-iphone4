use portquarry_mobile::{install_ipsw, InstallStage};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

fn main() {
    if let Err(error) = run() {
        eprintln!("install-ios-firmware: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let full = args.last().is_some_and(|option| option == "--full");
    if full {
        args.pop();
    }
    let [source, destination] = args.as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: PQ_FIRMWARE_KEY=<hex> install-ios-firmware <restore.ipsw> <new destination> [--full]",
        ));
    };
    let key = std::env::var("PQ_FIRMWARE_KEY").map_err(io::Error::other)?;
    let mut last = Instant::now();
    install_ipsw(
        Path::new(source),
        &key,
        Path::new(destination),
        &std::env::temp_dir(),
        full,
        |stage, done, total| {
            if last.elapsed() < Duration::from_secs(1) && done != total {
                return;
            }
            last = Instant::now();
            let name = match stage {
                InstallStage::Verify => "Verifying",
                InstallStage::Decrypt => "Decrypting",
                InstallStage::Unpack => "Unpacking",
            };
            eprintln!("{name} {:3}%", done * 100 / total.max(1));
        },
    )
}
