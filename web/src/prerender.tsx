import { renderToString } from "react-dom/server";
import { pageFor } from "./pages";

export const html = (path: string) => renderToString(pageFor(path));
