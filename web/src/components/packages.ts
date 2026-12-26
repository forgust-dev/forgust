// How a project's Python packages are published and installed: the commands, by the addresses the server gives.
// Not words: commands, and the names their tools read.
import type { S } from "../api/client";

export type PythonIndex = S["PythonIndex"];

/** An index's name as uv writes it in its environment's variables. */
const inEnv = (at: PythonIndex) => at.index_name.toUpperCase().replace(/[^A-Z0-9]/g, "_");

/** What uv reads to sign in to an index. */
export const uvSignIn = (at: PythonIndex, user: string, password: string) => `export UV_INDEX_${inEnv(at)}_USERNAME=${user} UV_INDEX_${inEnv(at)}_PASSWORD=${password}`; // not words: a command

/** uv takes the package from that index alone, whatever another one calls by its name. */
export const uvAdd = (at: PythonIndex, what: string) => `uv add --index ${at.index_name}=${at.index} ${what}`; // not words: a command

export const pipInstall = (at: PythonIndex, what: string, signIn?: string) => `pip install --index-url ${signIn ? at.index.replace("://", `://${signIn}@`) : at.index} ${what}`; // not words: a command

export const uvPublish = (at: PythonIndex) => `uv publish --publish-url ${at.publish}`; // not words: a command

export const twineUpload = (at: PythonIndex) => `twine upload --repository-url ${at.publish} dist/*`; // not words: a command
