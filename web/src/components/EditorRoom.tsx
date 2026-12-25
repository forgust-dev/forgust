/** The editor's box while it or its file loads: as large as the editor, so what is under it does
 *  not move down when it comes. Not in CodeEditor.tsx, the chunk it stands in for. */
export const EditorRoom = ({ text }: { text: string }) => (
  <div className="code-editor editor-room" aria-busy="true">
    <span className="muted small">{text}</span>
  </div>
);
