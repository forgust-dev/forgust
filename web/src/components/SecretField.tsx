import type { ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { useSession } from "../session";
import { Field, PasswordInput } from "./ui";

/** A password or a token to store: where `whose` settings can refer to the secret storage, its hint says how. */
export function SecretField({ label, hint = "", whose, ...input }: { label: string; hint?: string; whose?: "admin" | "projects" } & ComponentProps<typeof PasswordInput>) {
  const { t } = useTranslation();
  const { secretStorage } = useSession();
  const reference = whose && secretStorage[whose] ? t("secret_field.reference", { reference: "secretref:mount/path#field" }) : "";
  return (
    <Field label={label} hint={[hint, reference].filter(Boolean).join(" ")}>
      <PasswordInput autoComplete="new-password" {...input} />
    </Field>
  );
}
