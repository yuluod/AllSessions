fn main() -> std::process::ExitCode {
    match allsessions_lib::mcp_prototype::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("AllSessions MCP：{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
