// musl's allocator is slow where few allocates most (layout, search,
// highlighting).
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    few::startup::main_entry()
}
