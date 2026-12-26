import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { unlessLeft } from "../shell/arrive";
import { useDebounced } from "./ui";

/**
 * What a list shows is in its address: its filters, its search (`?search=`) and its page (`?page=`), so
 * that Back from what it led to, a reload or a link finds it as it was. The search goes there once the
 * typing settles; another search or filter starts at the first page.
 */
export function useListAddress() {
  const [params, setParams] = useSearchParams();
  const search = params.get("search") ?? "";
  const page = Math.max(1, Math.trunc(Number(params.get("page"))) || 1);
  const [typed, setTyped] = useState(search);
  const settled = useDebounced(typed.trim(), 250);
  // the search this list wrote: any other one in the address (Back, a link) takes the field's place,
  // this one never does, as more may have been typed since
  const wrote = useRef(search);
  const put = (k: string, v: string) => {
    // the address as it is now: a filter may have changed since this was drawn
    const next = new URLSearchParams(window.location.search);
    if (v) next.set(k, v);
    else next.delete(k);
    if (k !== "page") next.delete("page");
    setParams(next, { replace: true });
  };
  useEffect(() => {
    if (search === wrote.current) return;
    wrote.current = search;
    setTyped(search);
  }, [search]);
  useEffect(() => {
    if (settled === search) return;
    return unlessLeft(() => {
      wrote.current = settled;
      put("search", settled);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settled]);
  return {
    params,
    /** Change one filter of the address ("" removes it). */
    set: put,
    /** What is searched, and what the field holds. */
    search,
    typed,
    setTyped,
    page,
    setPage: (n: number) => put("page", n > 1 ? String(n) : ""),
  };
}
