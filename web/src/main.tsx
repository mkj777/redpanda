import { StrictMode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import { App } from "./App";
import "./index.css";

const root = document.getElementById("root")!;
const page = (
  <StrictMode>
    <App />
  </StrictMode>
);

// The build puts the finished page into index.html, the dev server does not.
if (root.hasChildNodes()) hydrateRoot(root, page);
else createRoot(root).render(page);
