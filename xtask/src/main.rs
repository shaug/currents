mod checks;
mod cipher;
mod financekit_gate;
mod inventory;
mod native;
mod quality;
mod readiness;
mod report;
mod test_pool;

fn main() {
    if let Err(error) = checks::run(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
