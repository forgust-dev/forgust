// How a project's Python packages are published and installed: the commands, by the address the server gives.
// Not words: commands, and the names their tools read.

/** The name an index goes by in uv: from its project's full path, as
 *  one file may name several. The server names it so too (services/install.rs). */
export const indexName = (path: string) => path.replace(/[^A-Za-z0-9._-]/g, "-");

/** A name as uv writes it in its environment's variables. */
const inEnv = (index: string) => index.toUpperCase().replace(/[^A-Z0-9]/g, "_");

/** The index pip and uv read, under the address packages are published at. */
export const indexUrl = (address: string) => `${address}/simple/`;

/** What uv reads to sign in to an index. */
export const uvSignIn = (index: string, user: string, password: string) => `export UV_INDEX_${inEnv(index)}_USERNAME=${user} UV_INDEX_${inEnv(index)}_PASSWORD=${password}`; // not words: a command

/** uv takes the package from that index alone, whatever another one calls by its name. */
export const uvAdd = (index: string, address: string, what: string) => `uv add --index ${index}=${indexUrl(address)} ${what}`; // not words: a command

export const pipInstall = (address: string, what: string, signIn?: string) => `pip install --index-url ${signIn ? indexUrl(address).replace("://", `://${signIn}@`) : indexUrl(address)} ${what}`; // not words: a command

export const uvPublish = (address: string) => `uv publish --publish-url ${address}`; // not words: a command

export const twineUpload = (address: string) => `twine upload --repository-url ${address} dist/*`; // not words: a command
