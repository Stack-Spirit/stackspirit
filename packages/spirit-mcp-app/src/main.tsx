import { useApp } from "@modelcontextprotocol/ext-apps/react";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";

import { Cockpit } from "./Cockpit";
import { Controller } from "./controller";
import "./theme.css";

function Root() {
  const [controller, setController] = useState<Controller | null>(null);
  const { app, isConnected, error } = useApp({
    appInfo: { name: "stackspirit-fleet", version: "0.1.0" },
    capabilities: {},
    // Handlers are registered here, before `useApp` calls `app.connect()`.
    onAppCreated: (created) => setController(new Controller(created)),
  });

  useEffect(() => {
    if (isConnected && controller) controller.start();
    return () => controller?.dispose();
  }, [isConnected, controller]);

  if (!controller) {
    return (
      <main className="shell">
        <div className="empty-state" role="status">
          <strong>{error ? "Can't reach StackSpirit" : "Connecting"}</strong>
          <p className="muted">{error?.message ?? "Waiting for the host."}</p>
        </div>
      </main>
    );
  }
  return <Cockpit controller={controller} app={app} />;
}

// No StrictMode: it would create a second App and run `connect()` twice against the host.
createRoot(document.getElementById("root")!).render(<Root />);
