// VS Code client for the Morrow language server (`morrow lsp`).
//
// The extension starts `morrow lsp` over stdio, forwards the `morrow.*`
// settings to it, and adds two commands: run the current file's tests in a
// task terminal, and restart the server.

import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from "vscode-languageclient/node";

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

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  output = vscode.window.createOutputChannel("Morrow");
  context.subscriptions.push(
    output,
    vscode.commands.registerCommand("morrow.runTests", runTests),
    vscode.commands.registerCommand("morrow.restartServer", restartClient),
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
