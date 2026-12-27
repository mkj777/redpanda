import { createRoot, hydrateRoot } from "react-dom/client";
import { pageFor } from "./pages";
import "./index.css";

const root = document.getElementById("root")!;
const page = pageFor(location.pathname);

// The build puts the finished page into the HTML, the dev server does not.
if (root.hasChildNodes()) hydrateRoot(root, page);
else createRoot(root).render(page);
