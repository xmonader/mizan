// Starts `mizan lsp` for Mizan files, and `mizan dap` for debug sessions of type `mizan`.
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

let client;

function mizanPath() {
  return vscode.workspace.getConfiguration("mizan").get("server.path") || "mizan";
}

// The debug adapter is the `mizan dap` command, over stdin/stdout.
class MizanAdapterFactory {
  createDebugAdapterDescriptor() {
    return new vscode.DebugAdapterExecutable(mizanPath(), ["dap"]);
  }
}

// F5 with no launch.json debugs the file in the active editor.
class MizanConfigurationProvider {
  resolveDebugConfiguration(folder, config) {
    if (!config.type && !config.request && !config.name) {
      const editor = vscode.window.activeTextEditor;
      if (editor && editor.document.languageId === "mizan") {
        config.type = "mizan";
        config.request = "launch";
        config.name = "Debug the current file";
        config.program = editor.document.fileName;
      }
    }
    if (!config.program) {
      return vscode.window.showInformationMessage("Set `program` to a .mz file or a project directory.").then(() => undefined);
    }
    return config;
  }
}

function activate(context) {
  const server = { command: mizanPath(), args: ["lsp"] };
  client = new LanguageClient(
    "mizan",
    "Mizan",
    { run: server, debug: server },
    {
      documentSelector: [
        { scheme: "file", language: "mizan" },
        { scheme: "untitled", language: "mizan" },
      ],
    }
  );
  context.subscriptions.push({ dispose: () => client && client.stop() });
  context.subscriptions.push(vscode.debug.registerDebugAdapterDescriptorFactory("mizan", new MizanAdapterFactory()));
  context.subscriptions.push(vscode.debug.registerDebugConfigurationProvider("mizan", new MizanConfigurationProvider()));
  return client.start();
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
