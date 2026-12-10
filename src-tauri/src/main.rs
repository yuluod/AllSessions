#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(feature = "mcp-prototype")]
    if let Some(result) = allsessions_lib::mcp_prototype::run_desktop_bridge(
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
    ) {
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    allsessions_lib::run();
}
