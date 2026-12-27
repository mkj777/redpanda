import { StrictMode } from "react";
import { App } from "./App";
import { ClaudeMcp } from "./ClaudeMcp";

/** The page for a path, the same one in the build and in the browser. */
export const pageFor = (path: string) => <StrictMode>{path.startsWith("/claude-mcp") ? <ClaudeMcp /> : <App />}</StrictMode>;
