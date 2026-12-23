# Release QA Checklist

Use this checklist to perform final manual QA sweeps before tagging and publishing any public alpha release. Testing must be completed on a standard, target Windows OS environment.

---

## 1. Clean Install
- [ ] Run the generated installer `Omnira_0.1.0_x64-setup.exe` on a machine or VM where Omnira was not previously installed (or after running a full clean uninstall).
- [ ] Verify the installation process completes without UAC errors, warnings, or dependency prompts.
- [ ] Confirm that all application files and runtimes are successfully placed under `C:\Program Files\Omnira`.
- [ ] Confirm that no runtime user files are placed in Program Files (they must belong to `%LOCALAPPDATA%`).

## 2. Offline First Run with a Local GGUF
- [ ] Turn off all network interfaces (disconnect Wi-Fi, unplug Ethernet, or enable Airplane Mode).
- [ ] Launch Omnira for the first time.
- [ ] Complete the welcome and privacy onboarding steps.
- [ ] On Add a model, the primary actions are choose an existing local `.gguf` or skip. There is no in-app download and no Hugging Face (or other) deep link.
- [ ] Verify that a local `.gguf` model can be imported from your local disk. If you skip, you can add one later from the Models empty state.
- [ ] Confirm that the model is referenced in-place without triggering network calls or copy operations.
- [ ] Confirm that onboarding successfully concludes and transitions you to the Chat screen.

## 3. Model Startup and Chat
- [ ] From the main Chat interface (with network interfaces still disabled), click to start your active model.
- [ ] Verify that the visual loading state displaying "Starting local model..." appears.
- [ ] Confirm that the model starts up and transitions to "Ready when you are" or opens the chat inputs.
- [ ] While the model loads, confirm that **no console or Windows Terminal window appears** at any point, and that none is left open once the model is ready (Task Manager shows a single `llama-server.exe` under `omnira.exe`).
- [ ] Confirm the status pill reads "Running locally · llama.cpp" and its tooltip names only the engine ("Engine: llama.cpp"). The accelerator appears only in Advanced Diagnostics.
- [ ] With Discord/Steam/RTSS running, load a model — Vulkan must succeed with no ErrorDeviceLost.
- [ ] Send a message (e.g. "Say hello in one short sentence").
- [ ] Verify that token generation streams back in real-time.
- [ ] Test the unmistakable "Stop" generation control: press the Stop button during active generation and verify the stream immediately halts while preserving the partial response.
- [ ] Start a long generation, switch to Models, then back to Chat: the response is still streaming (or finished) -- it must not be lost.
- [ ] Click-drag across an assistant reply and a user message and press Ctrl+C: the text is selectable and copies.
- [ ] Press **Unload model** in the Chat header: `llama-server.exe` exits, the pill shows "No model running", and the composer shows "Choose a model to start". Repeat via the Models screen button.
- [ ] Load a large model and press **Cancel loading** while it is still starting: loading stops, no error is shown, and `llama-server.exe` is gone.
- [ ] With a model loaded and a conversation open, remove that model on the Models screen and return to Chat: the engine is unloaded, a "no longer available" notice appears, and sending is disabled (no "Thinking..." without a model).

## 3b. Create
Needs one local SD 1.x, SD 2.x, or SDXL model file. Keep network interfaces disabled for the first job. Use a distinctive test prompt and never copy it into notes or screenshots.

- [ ] Before testing on a machine that has the source repository, rename `apps/desktop/src-tauri/binaries` aside. Installed builds also look there, so a broken bundle could otherwise pass.
- [ ] Create appears in the sidebar between Chat and Models. It says "Running locally", and Steps, CFG scale, Seed, and Sampler are inside a collapsed "Advanced options".
- [ ] Add an image model. It is listed with its architecture, and the file's size and modified time are unchanged.
- [ ] Generate an image with networking off. Progress is visible, no console window appears, and the image shows in Create.
- [ ] During loading and again during sampling, `netstat -ano` lists no entries for the `sd-cli.exe` PID.
- [ ] Start a job, switch to Chat and Settings, then return: progress and Cancel are still there, and the prompt is still in the form.
- [ ] Press Cancel during loading and again during sampling: `sd-cli.exe` is gone within 2 seconds and no image is added.
- [ ] Quit and relaunch: the gallery still shows the images.
- [ ] Delete one image, then use Clear all images: files and gallery entries are both gone after a relaunch. Clear all is disabled while a job runs.
- [ ] Remove the image model: its file and the images made with it remain.
- [ ] Force-kill `omnira.exe` mid-job: `sd-cli.exe` exits, and the next launch empties `%LOCALAPPDATA%\Omnira\images\.staging`.
- [ ] A moved model file, an invalid `.safetensors` file, a chat GGUF added as an image model, and a missing image engine each show one friendly message that does not mention the chat engine.
- [ ] No Create state names Vulkan, CUDA, CPU, or GPU.
- [ ] Settings shows the "Generated images" folder. Advanced Diagnostics shows the image engine and its mode.
- [ ] Export diagnostics (redacted): it contains `image_runtime`, and neither the test prompt nor your Windows user name.
- [ ] The saved PNG contains no `tEXt`, `zTXt`, or `iTXt` chunk, and the logs contain no prompt text.
- [ ] With a chat model loaded, generate an image: chat still answers afterwards without reloading.

## 4. CPU Fallback Notice
- [ ] Force a CPU fallback (e.g. by selecting a model that exceeds GPU memory capacity or running in an environment without Vulkan support).
- [ ] Verify that a performance notice is displayed in the main Chat experience stating:
  *"Running on CPU. Responses may take longer on this computer."*
- [ ] Confirm that the notice is dismissible for the current session.
- [ ] Click "View details" on the notice and verify it redirects you to the Advanced Diagnostics panel, where the fallback detail includes the engine's startup output (the reason Vulkan failed).
- [ ] Confirm that the notice does not show up when Vulkan/GPU acceleration starts successfully.
- [ ] Restart Omnira and load the model again: it starts on CPU (remembered), the notice still appears, and Advanced Diagnostics offers "Try GPU acceleration again". Press it, reload the model, and confirm Vulkan is attempted first.

## 4b. Theme
- [ ] In Settings, switch Theme to Light: the whole app (sidebar, chat, cards, inputs) switches immediately without restart, and text stays readable.
- [ ] Restart Omnira: the light theme is still applied. Switch back to Dark and confirm the same.

## 4c. Branding
- [ ] The window title bar, taskbar, Start menu, and installer show the Omnira ring icon, not the stock Tauri icon.

## 5. Conversation Rename, Model Rename, and Delete Confirmation
- [ ] Create a new conversation or send a first message.
- [ ] Verify that double-clicking the conversation title in the sidebar or clicking the Pencil icon triggers rename mode.
- [ ] Select the conversation and press `F2` to verify it triggers rename mode.
- [ ] Type a new name and press `Enter` (or click away to trigger Blur) to save.
- [ ] Verify that pressing `Escape` correctly cancels the edit without changing the title.
- [ ] Attempt to save a blank/whitespace-only title and verify that it cancels/reverts to the original title rather than saving a blank name.
- [ ] On the Models screen, rename a model via Pencil, double-click, or `F2`; confirm the display name changes and the file path is unchanged.
- [ ] Hover over a conversation item, click the Trash icon, and verify that a warning dialog pops up confirming the deletion.
- [ ] Cancel the deletion and confirm the data is preserved; approve the deletion and verify it is permanently wiped.

## 6. Restart/Persistence
- [ ] Close the application.
- [ ] Launch the application again (offline).
- [ ] Confirm that your settings, onboarding state, previously active conversation, and full message history are loaded and accessible.
- [ ] Verify the conversation that was open before quitting is selected again on launch, and that deleting that conversation (or clearing all conversations) leaves Chat on the empty state after the next launch instead of a stale thread.

## 7. Normal Close and Forced-Close Orphan-Process Check
- [ ] Load a model so `llama-server.exe` is running (verify it via Task Manager).
- [ ] Close Omnira normally. Verify in Task Manager that both `omnira.exe` and `llama-server.exe` terminate completely.
- [ ] Load the model again. While the model is active, forcefully terminate `omnira.exe` (via Task Manager "End Task" or PowerShell `Stop-Process`).
- [ ] Confirm that the child process `llama-server.exe` is immediately reaped and does not leak as an orphan process.
- [ ] Repeat the normal and forced close while an image is being created: no `sd-cli.exe` remains.

## 8. Uninstall and Reinstall Behavior
- [ ] Run the uninstaller (`C:\Program Files\Omnira\uninstall.exe`).
- [ ] Confirm that the application folder in `Program Files\Omnira` is completely removed.
- [ ] Verify that all user-generated data under `%LOCALAPPDATA%\Omnira\` (including `omnira.db` database, configs, and `images\`) remains **intact** and is not deleted.
- [ ] Verify that all chat and image model files on disk are **intact** and were not deleted.
- [ ] Reinstall the application and verify that your historical conversations, generated images, and settings are immediately recognized.
