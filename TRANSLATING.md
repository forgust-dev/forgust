# Translating Forgust

The web app is written in English and translated into French. It is under way: the
sign-in pages, the menus and Home are translated, the other pages are still in English
only. The language is chosen from the avatar's menu, or from the button at the top of the
sign-in page.

## Translate

Translations are made in [Accent](https://www.accent.reviews), in the browser: no code,
no git.

1. Sign in to Forgust's Accent, <https://accent.forgust.dev>.
2. A maintainer adds you to the project, by the email address of the account you signed in
   with. Send it to them privately, not in an issue.
3. Pick your language and translate. A reviewer approves what you wrote, and it comes
   into the app with the next pull request the bot opens.

Some rules:

- Keep what is between braces as it is: `{{email}}` is replaced by an address.
- Keep the tags, around the words they belong to: `<a>Create an account</a>` is a link,
  `<code>…</code>` a command, which is not translated.
- Strings ending in `_one`, `_many` and `_other` are one sentence for different numbers.
  French uses `_one` for 0 and 1, `_many` for round millions ("1 000 000 de fichiers"), and
  `_other` for the rest.
- In French: *vous*, the apostrophe `’`, quotes `« »`, and a no-break space before
  `: ; ? !`.
- An English string is wrong or unclear? Say so in a comment on it.

## In the code

Each file of `web/src/locales/en/` is a namespace in the app and a document in Accent.

- English is changed here, in a pull request; the other languages in Accent. A pull
  request that adds a string may come with its translation: Accent takes it as long as
  nobody touched that string there.
- When an English string changes meaning, give it a new key: its old translations would
  stay under the old one.
- Words are read with `useTranslation("auth")` and `t("login.title")`; the typecheck
  refuses a key English does not have. A sentence with a link or code in it is one string,
  shown with `<Trans>`.
- A string that counts has every plural form one of our languages needs, in English
  too (`files_one`, `files_many`, `files_other`), as Accent only knows the keys English has.
- The catalogs every page needs (`common`, `nav`, `shell`, `home`, `auth`) are in the main bundle.
  A page's own load with its code: `chunk(withWords(["issues"], () => import("./Issues")))`, its
  file named in `PageWords` (`web/src/i18n.ts`). A component several pages share has its words in
  `common`, and is translated with the first of them.
- `npm run locales`, in `web/`, checks every catalog and counts what is left. A string not
  translated shows in English.
- `npm run words` fails on words written in the code. A new file has its words in the
  catalogs from the start, in English at least. The files from before, still to translate,
  are in `web/scripts/words-left.txt`: take a file's line out with its last word, and add
  none. `npm run words -- --list pages/project` lists what is left there. Text nobody sees
  that it takes for words: end the line with `// not words: a query` (what it is).
- A page once translated is added to `web/e2e/words.spec.ts`, which reads it in a test
  language (`en-XA`: every string in accents, so plain letters are words left out; to see
  it, `localStorage["forgust.language"] = '"en-XA"'`, then reload).

To add a language: its revision in Accent, a line in `LANGUAGES` (`web/src/i18n.ts`), and
its folder, which the next sync fills.

## The sync (maintainers)

`.github/workflows/translations.yml` runs every night, and when the catalogs change on
`main`. It needs, in the repository's settings:

| | |
| --- | --- |
| variable `ACCENT_API_URL` | the instance's address, `https://…` |
| variable `ACCENT_PROJECT` | the project's id (in its address in Accent) |
| secret `ACCENT_API_KEY` | an API token of the project |
| secret `TRANSLATIONS_TOKEN` | optional: a token that may write contents and pull requests. Without it, CI does not start on the bot's pull requests, until one closes and reopens them |

Without `TRANSLATIONS_TOKEN`, Actions must also be allowed to create pull requests
(Settings › Actions › General).

In Accent, the project's main language is English (`en`), with French (`fr`) added to it.
The first sync sends both. Whoever translates gets the role *translator*, which can
write but not approve; whoever checks a language, *reviewer*.
