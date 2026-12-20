// Starts `mizan lsp` for Mizan files.
const vscode = require("vscode");
const { LanguageClient } = require("vscode-languageclient/node");

let client;

function activate(context) {
  const command = vscode.workspace.getConfiguration("mizan").get("server.path") || "mizan";
  const server = { command, args: ["lsp"] };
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
  return client.start();
}

function deactivate() {
  return client ? client.stop() : undefined;
}

module.exports = { activate, deactivate };
