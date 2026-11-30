import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { captureToken } from "./api";
import { App } from "./App";
import "./styles.css";

const hasToken = Boolean(captureToken());

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App hasToken={hasToken} />
  </StrictMode>,
);
