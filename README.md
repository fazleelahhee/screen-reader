screencapture

A small tool that captures your monitor when you press Ctrl+8, saves a PNG file, and (optionally) uploads the image to ChatGPT for analysis.

By default, screenshots are saved to the current working directory. If the environment variable OPENAI_API_KEY is set, the app will upload the saved image to OpenAI’s API using the prompt embedded in the code and print the answer.

How to add/set the OPENAI_API_KEY environment variable

The program reads your API key from the environment variable named OPENAI_API_KEY. If it’s not set, the upload step is skipped and you’ll see:

  OPENAI_API_KEY not set; skipping upload to ChatGPT.

You can set this variable temporarily (for a single terminal session) or persistently (so it’s available every time you open a terminal or run via your IDE).

Quick, one‑time use (temporary in the current shell)

- macOS/Linux (bash or zsh):
  - Run the app with the variable set inline:
    OPENAI_API_KEY=your_key_here cargo run --release
  - Or export it for the current shell session, then run:
    export OPENAI_API_KEY=your_key_here
    cargo run --release

- macOS/Linux (fish shell):
  - Set for this session only:
    set -x OPENAI_API_KEY your_key_here; cargo run --release

- Windows (PowerShell):
  - For the current session:
    $Env:OPENAI_API_KEY = "your_key_here"
    cargo run --release

- Windows (Command Prompt, cmd.exe):
  - For the current session:
    set OPENAI_API_KEY=your_key_here && cargo run --release

Persistent setup (so you don’t have to set it every time)

- macOS/Linux (bash/zsh):
  1) Determine your shell: echo $SHELL
  2) Add this line to your shell startup file:
     - For bash: open (or create) ~/.bashrc and add:
       export OPENAI_API_KEY="your_key_here"
     - For zsh: open (or create) ~/.zshrc and add:
       export OPENAI_API_KEY="your_key_here"
  3) Apply the change:
     - bash: source ~/.bashrc
     - zsh: source ~/.zshrc
  4) Verify: echo $OPENAI_API_KEY

- macOS/Linux (fish):
  - Create a universal variable so it persists across sessions:
    set -Ux OPENAI_API_KEY your_key_here
  - Verify:
    echo $OPENAI_API_KEY

- Windows (PowerShell, persistent for user):
  1) Set a persistent user environment variable:
     [Environment]::SetEnvironmentVariable("OPENAI_API_KEY", "your_key_here", "User")
  2) Restart PowerShell or your IDE and verify:
     echo $Env:OPENAI_API_KEY

- Windows (System GUI):
  1) Open “Environment Variables” (on Windows 10/11: Start menu → type “environment variables” → “Edit the system environment variables” → “Environment Variables…”).
  2) Under “User variables”, click “New…”.
  3) Name: OPENAI_API_KEY; Value: your_key_here; click OK.
  4) Restart terminals/IDEs that should see the new variable.

How to verify the variable is set

- macOS/Linux (bash/zsh):
  echo $OPENAI_API_KEY
- macOS/Linux (fish):
  echo $OPENAI_API_KEY
- Windows (PowerShell):
  echo $Env:OPENAI_API_KEY
- Windows (cmd):
  echo %OPENAI_API_KEY%

If it prints your key (or at least something, if you keep it concealed), it’s set. If it prints nothing or a blank line, it’s not set in that environment.

Unsetting the variable

- macOS/Linux (bash/zsh):
  unset OPENAI_API_KEY
- macOS/Linux (fish):
  set -e OPENAI_API_KEY
- Windows (PowerShell): (current session only)
  Remove-Item Env:OPENAI_API_KEY

Using the app

- Build and run:
  cargo run --release
  - Optional args:
    1) Monitor index (default 1)
    2) Output directory (default .)
  Examples:
    cargo run --release -- 1 .
    cargo run --release -- 0 ./shots

- Press Ctrl+8 to capture the selected monitor. The program prints the saved file path. If OPENAI_API_KEY is set, it will upload the image to ChatGPT and print the response.

JetBrains IDE (RustRover/CLion/IntelliJ) run configuration

- Open Run | Edit Configurations…
- Select your screencapture run configuration (or create one).
- In Environment variables, add a new variable:
  Name: OPENAI_API_KEY
  Value: your_key_here
- Apply and run. The program will inherit this variable.

Troubleshooting

- Message: "OPENAI_API_KEY not set; skipping upload to ChatGPT."
  - The variable is not visible to the app. Set it in the same shell/IDE session you use to run the app, or configure it persistently.

- Network/HTTP errors to OpenAI:
  - Ensure you have internet access.
  - Corporate proxies/firewalls may require proxy configuration in your environment (HTTP_PROXY/HTTPS_PROXY). This app uses reqwest’s blocking client with a 20s timeout.

Security notes

- Treat your API key like a password.
- Avoid committing it to source control or putting it into scripts checked into a repo.
- Prefer setting it in your shell profile or IDE run configuration rather than hardcoding.

WebSocket push of ChatGPT responses

- The app now starts a built-in WebSocket server to push ChatGPT responses to connected clients.
- Address: ws://127.0.0.1:9001 by default. Override with env var WS_ADDR (e.g., WS_ADDR=0.0.0.0:9001).
- Connect from a browser or any WS client and you'll receive a "connected" message then the next ChatGPT response after you press Ctrl+8.
- Example (browser console):
  const ws = new WebSocket("ws://127.0.0.1:9001");
  ws.onmessage = (e) => console.log("WS:", e.data);
- Example (wscat): wscat -c ws://127.0.0.1:9001

Additional note: .shenv/.env support

- This app now auto-loads environment variables from a .shenv file in the project root at startup.
- If .shenv is not found, it will also look for a .env file.
- Format: each line should be KEY=VALUE, for example:
  OPENAI_API_KEY=sk-yourkey
- After creating or changing .shenv/.env, re-run the app so it picks up the values.
- Precedence: process environment variables still take effect; .shenv/.env are just convenient loaders for local development.
