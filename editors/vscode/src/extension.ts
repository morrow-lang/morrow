// VS Code client for the Morrow language server (`morrow lsp`) and the Morrow
// Replay time-travel debugger (`morrow dap`).
//
// The extension starts `morrow lsp` over stdio, forwards the `morrow.*`
// settings to it, and adds commands to run the current file's tests in a task
// terminal and to restart the server. Debug sessions of type `morrow` run
// `morrow dap` over stdio; `Morrow: Open Morrow Replay Timeline` opens a panel
// that lists host calls, forks timelines, compares them, and creates
// regression tests through the adapter's `morrow/*` requests.

import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";
import { ReplayPanel } from "./replayPanel";

const LANGUAGE_ID = "morrow";
const CONFIG_SECTION = "morrow";

let client: LanguageClient | undefined;
let output: vscode.OutputChannel | undefined;

interface ServerSettings {
  command: string;
  args: string[];
}

function config(): vscode.WorkspaceConfiguration {
  return vscode.workspace.getConfiguration(CONFIG_SECTION);
}

/** Expand `~` and resolve relative paths against the first workspace folder. */
function resolveCommand(raw: string): string {
  const trimmed = raw.trim() || "morrow";
  let command = trimmed;
  if (command === "~" || command.startsWith("~/")) {
    command = path.join(os.homedir(), command.slice(1));
  }
  const isBareName = !command.includes("/") && !command.includes("\\");
  if (isBareName || path.isAbsolute(command)) {
    return command;
  }
  const folder = vscode.workspace.workspaceFolders?.[0];
  return folder ? path.join(folder.uri.fsPath, command) : command;
}

function serverSettings(): ServerSettings {
  const settings = config();
  return {
    command: resolveCommand(settings.get<string>("server.path", "morrow")),
    args: settings.get<string[]>("server.args", ["lsp"]),
  };
}

/** Settings the server reads at startup and on `workspace/didChangeConfiguration`. */
function initializationOptions(): Record<string, unknown> {
  const settings = config();
  return {
    inlayHints: { enable: settings.get<boolean>("inlayHints.enable", true) },
    tests: { runOnSave: settings.get<boolean>("tests.runOnSave", true) },
  };
}

function createClient(): LanguageClient {
  const { command, args } = serverSettings();
  const executable = { command, args, transport: TransportKind.stdio };
  const serverOptions: ServerOptions = { run: executable, debug: executable };

  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: "file", language: LANGUAGE_ID },
      { scheme: "untitled", language: LANGUAGE_ID },
    ],
    synchronize: {
      configurationSection: CONFIG_SECTION,
      fileEvents: vscode.workspace.createFileSystemWatcher("**/{*.mr,morrow.toml}"),
    },
    initializationOptions: initializationOptions(),
    outputChannel: output,
    middleware: {
      // Respect `morrow.inlayHints.enable` even if the server ignores it.
      provideInlayHints: (document, range, token, next) =>
        config().get<boolean>("inlayHints.enable", true)
          ? next(document, range, token)
          : [],
    },
  };

  return new LanguageClient(LANGUAGE_ID, "Morrow Language Server", serverOptions, clientOptions);
}

async function startClient(): Promise<void> {
  const next = createClient();
  client = next;
  try {
    await next.start();
  } catch (error) {
    client = undefined;
    const { command } = serverSettings();
    const message = error instanceof Error ? error.message : String(error);
    const choice = await vscode.window.showErrorMessage(
      `Morrow: could not start the language server with \`${command}\`: ${message}`,
      "Open Settings",
    );
    if (choice === "Open Settings") {
      await vscode.commands.executeCommand("workbench.action.openSettings", "morrow.server");
    }
  }
}

async function stopClient(): Promise<void> {
  const current = client;
  client = undefined;
  if (current) {
    await current.stop();
  }
}

async function restartClient(): Promise<void> {
  await stopClient();
  await startClient();
}

/** Run `morrow test <file>` for the active Morrow file in a task terminal. */
async function runTests(): Promise<void> {
  const document = vscode.window.activeTextEditor?.document;
  if (!document || document.languageId !== LANGUAGE_ID) {
    await vscode.window.showWarningMessage("Morrow: open a .mr file to run its tests.");
    return;
  }
  if (document.isUntitled) {
    await vscode.window.showWarningMessage("Morrow: save the file before running its tests.");
    return;
  }
  if (document.isDirty) {
    await document.save();
  }

  const file = document.uri.fsPath;
  const folder = vscode.workspace.getWorkspaceFolder(document.uri);
  const { command } = serverSettings();
  const task = new vscode.Task(
    { type: LANGUAGE_ID, file },
    folder ?? vscode.TaskScope.Workspace,
    `test ${path.basename(file)}`,
    LANGUAGE_ID,
    new vscode.ProcessExecution(command, ["test", file], {
      cwd: folder?.uri.fsPath ?? path.dirname(file),
    }),
  );
  task.group = vscode.TaskGroup.Test;
  task.presentationOptions = {
    reveal: vscode.TaskRevealKind.Always,
    clear: true,
  };
  await vscode.tasks.executeTask(task);
}

/** Runs `morrow dap` over stdio for every `morrow` debug session. */
class MorrowDebugAdapterFactory implements vscode.DebugAdapterDescriptorFactory {
  createDebugAdapterDescriptor(
    session: vscode.DebugSession,
  ): vscode.ProviderResult<vscode.DebugAdapterDescriptor> {
    const { command } = serverSettings();
    const folder = session.workspaceFolder ?? vscode.workspace.workspaceFolders?.[0];
    return new vscode.DebugAdapterExecutable(
      command,
      ["dap"],
      folder ? { cwd: folder.uri.fsPath } : undefined,
    );
  }
}

/** Fills in a launch configuration for F5 on a `.mr` file and asks for a missing transcript. */
class MorrowDebugConfigurationProvider implements vscode.DebugConfigurationProvider {
  async resolveDebugConfiguration(
    folder: vscode.WorkspaceFolder | undefined,
    config: vscode.DebugConfiguration,
  ): Promise<vscode.DebugConfiguration | undefined> {
    if (!config.type && !config.request && !config.name) {
      const document = vscode.window.activeTextEditor?.document;
      if (!document || document.languageId !== LANGUAGE_ID) {
        return config;
      }
      config.type = LANGUAGE_ID;
      config.request = "launch";
      config.name = "Morrow Replay";
      config.program = document.uri.fsPath;
      config.stopOnEntry = true;
    }
    if (config.type === LANGUAGE_ID && !config.transcript) {
      const picked = await vscode.window.showOpenDialog({
        title: "Morrow Replay: choose a recorded transcript",
        canSelectMany: false,
        defaultUri: folder?.uri,
        filters: { "Morrow transcript": ["json"] },
      });
      if (!picked || picked.length === 0) {
        return undefined;
      }
      config.transcript = picked[0].fsPath;
    }
    return config;
  }
}

/** Tells the Replay panel when a `morrow` session stops or gains a timeline thread. */
const replayTracker: vscode.DebugAdapterTrackerFactory = {
  createDebugAdapterTracker(session: vscode.DebugSession): vscode.DebugAdapterTracker {
    return {
      onDidSendMessage(message: { type?: string; event?: string; body?: unknown }) {
        if (message.type === "event" && (message.event === "stopped" || message.event === "thread")) {
          ReplayPanel.notify(session, message.event, message.body);
        }
      },
    };
  },
};

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  output = vscode.window.createOutputChannel("Morrow");
  context.subscriptions.push(
    output,
    vscode.commands.registerCommand("morrow.runTests", runTests),
    vscode.commands.registerCommand("morrow.restartServer", restartClient),
    vscode.commands.registerCommand("morrow.openReplay", () =>
      ReplayPanel.show(context.extensionUri),
    ),
    vscode.debug.registerDebugAdapterDescriptorFactory(
      LANGUAGE_ID,
      new MorrowDebugAdapterFactory(),
    ),
    vscode.debug.registerDebugConfigurationProvider(
      LANGUAGE_ID,
      new MorrowDebugConfigurationProvider(),
    ),
    vscode.debug.registerDebugAdapterTrackerFactory(LANGUAGE_ID, replayTracker),
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (
        event.affectsConfiguration("morrow.server.path") ||
        event.affectsConfiguration("morrow.server.args")
      ) {
        await restartClient();
      }
    }),
  );
  await startClient();
}

export async function deactivate(): Promise<void> {
  await stopClient();
}
