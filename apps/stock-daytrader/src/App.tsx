import { useState } from "react";
import Dashboard from "./components/Dashboard";
import Settings from "./components/Settings";

export default function App() {
  const [view, setView] = useState<"dashboard" | "settings">("dashboard");
  return view === "dashboard" ? <Dashboard onSettings={() => setView("settings")} /> : <Settings onBack={() => setView("dashboard")} />;
}
