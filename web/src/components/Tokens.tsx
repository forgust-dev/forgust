import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "../api/client";

const SCOPES = ["api", "read_api", "read_repository", "write_repository", "mcp"];

/**
 * A list behind `url`, with its create (POST `url`) and delete (DELETE
 * `url/id`): both refresh the list (`refresh`, for other writes), and either one's error shows in `error`.
 */
export function useCrudList<T, N = unknown>(queryKey: unknown[], url: string, onAdded: (n: N) => void) {
  const qc = useQueryClient();
  const list = useQuery({ queryKey, queryFn: () => api.get<T[]>(url) });
  const [error, setError] = useState<unknown>(null);
  const refresh = () => qc.invalidateQueries({ queryKey });
  const add = useMutation({
    mutationFn: (body: object) => api.post<N>(url, body),
    onSuccess: (n) => {
      onAdded(n);
      refresh();
    },
    onError: setError,
  });
  const remove = useMutation({ mutationFn: (id: number) => api.del(`${url}/${id}`), onSuccess: refresh, onError: setError });
  return { list, add, remove, refresh, error, setError };
}

export function ScopePicker({ scopes, onChange, options = SCOPES }: { scopes: string[]; onChange: (s: string[]) => void; options?: string[] }) {
  return (
    <div className="row wrap" style={{ gap: 16 }}>
      {options.map((s) => (
        <label key={s} className="check">
          <input type="checkbox" checked={scopes.includes(s)} onChange={(e) => onChange(e.target.checked ? [...scopes, s] : scopes.filter((x) => x !== s))} />
          <code>{s}</code>
        </label>
      ))}
    </div>
  );
}
