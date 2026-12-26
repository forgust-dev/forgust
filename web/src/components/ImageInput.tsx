import { useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type S } from "../api/client";
import { useMutation } from "../api/query";
import { AS_TYPED, Combobox } from "./controls";
import { ErrorBox } from "./ui";

/** An image without its tag and digest: `host:5000/name:1@sha256:…` is `host:5000/name`. */
const nameOf = (image: string) => image.trim().replace(/@.*$/, "").replace(/:[^:/]*$/, "");
const tagOf = (image: string) => image.trim().replace(/@.*$/, "").slice(nameOf(image).length + 1);

/**
 * An image the instance's jobs run in: a text, and a button that asks its registry for the
 * versions to choose from. Nothing is asked before it is pressed, and a registry that does not
 * answer (an air-gapped install) takes nothing away: the text is what is saved.
 */
export function ImageInput({ value, onChange, placeholder, renovate }: { value: string; onChange: (image: string) => void; placeholder?: string; renovate?: boolean }) {
  const { t } = useTranslation("admin");
  // empty: the default image, shown as the placeholder
  const image = value.trim() || placeholder || "";
  // the image the versions are of: typing another one closes the list
  const [listed, setListed] = useState("");
  const ask = useMutation({
    mutationFn: (of: string) => api.post<S["ImageVersions"]>("/admin/image_versions", { image: of, renovate: !!renovate }),
    onSuccess: (_, of) => setListed(of),
  });
  const found = ask.data && listed === image ? ask.data : undefined;
  // a version was chosen over one pinned by its digest, which was the other version's
  const unpinned = !!found && !!ask.variables?.includes("@") && !image.includes("@");
  return (
    <>
      <span className="image-input">
        <input className="mono" value={value} placeholder={placeholder} onChange={(e) => onChange(e.target.value)} {...AS_TYPED} />
        {found?.versions.length ? (
          <Combobox
            value={tagOf(image)}
            onChange={(tag) => {
              const next = `${nameOf(image)}:${tag}`;
              setListed(next);
              onChange(next);
            }}
            options={found.versions.map((v) => ({ value: v, label: v }))}
            label={t("image.version")}
          />
        ) : (
          <button type="button" className="btn" disabled={!image || ask.isPending} onClick={() => ask.mutate(image)}>
            {ask.isPending ? t("image.asking") : t("image.choose")}
          </button>
        )}
      </span>
      {unpinned && <span className="hint">{t("image.unpinned")}</span>}
      {found?.more && <span className="hint">{t("image.newest_only")}</span>}
      {found && !found.versions.length && <span className="hint">{t("image.none")}</span>}
      {ask.isError && ask.variables === image && (
        <>
          <ErrorBox error={ask.error} />
          <span className="hint">{t("image.type_it")}</span>
        </>
      )}
    </>
  );
}
