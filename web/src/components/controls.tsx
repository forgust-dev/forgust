// Form controls on Base UI primitives (keyboard, focus and ARIA handled there),
// styled by `styles.css` (`.select`, `.switch`, `.segmented`, `.choices`, `.dropdown`).
import { createContext, useContext, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactElement, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Autocomplete as BAutocomplete } from "@base-ui/react/autocomplete";
import { Combobox as BCombobox } from "@base-ui/react/combobox";
import { Menu as BMenu } from "@base-ui/react/menu";
import { Popover as BPopover } from "@base-ui/react/popover";
import { Radio } from "@base-ui/react/radio";
import { RadioGroup } from "@base-ui/react/radio-group";
import { Select as BSelect } from "@base-ui/react/select";
import { Switch as BSwitch } from "@base-ui/react/switch";
import { Check, ChevronDown, MoreHorizontal } from "lucide-react";
import { Link } from "react-router-dom";

/**
 * For a field that holds what a machine reads (a username, a path, a branch, an address, a code, a
 * search): kept as typed, without a capital, a correction or a spelling check.
 */
export const AS_TYPED = { autoCapitalize: "none", autoCorrect: "off", spellCheck: false } as const;

/** Inside a window (FormDialog): the popups its fields open show above it. */
export const InWindow = createContext(false);
/** A popup's layer: above the window it was opened from, if any (styles.css, `.positioner`). */
const usePositioner = () => (useContext(InWindow) ? "positioner over-window" : "positioner"); // not words: class names

export type Option = { value: string; label: ReactNode; hint?: ReactNode; disabled?: boolean; group?: string };

function item(o: Option) {
  return (
    <BSelect.Item key={o.value} value={o.value} className="select-item" disabled={o.disabled}>
      <BSelect.ItemIndicator className="select-check">
        <Check size={14} />
      </BSelect.ItemIndicator>
      <span className="select-text">
        <BSelect.ItemText>{o.label}</BSelect.ItemText>
        {o.hint && <span className="select-hint">{o.hint}</span>}
      </span>
    </BSelect.Item>
  );
}

/** Consecutive options of the same `group`. */
function groups<O extends { group?: string }>(options: O[]): [string | undefined, O[]][] {
  const out: [string | undefined, O[]][] = [];
  for (const o of options) {
    const last = out[out.length - 1];
    if (last && last[0] === o.group) last[1].push(o);
    else out.push([o.group, [o]]);
  }
  return out;
}

/** A select box. `label` names it when no `<label>` wraps it. */
/** A list opened from a box speaks the box's size: a box in a 13.5 px card opens a 13.5 px list,
 *  not the menus' 14 px. Read from the box as it opens. */
function useBoxFont<E extends HTMLElement = HTMLButtonElement>() {
  const ref = useRef<E>(null);
  const [size, setSize] = useState<string>();
  const onOpenChange = (open: boolean) => {
    if (open && ref.current) setSize(getComputedStyle(ref.current).fontSize);
  };
  return { ref, style: size ? { fontSize: size } : undefined, onOpenChange };
}

export function Select({
  value,
  onChange,
  options,
  label,
  placeholder,
  id,
  style,
  className,
  title,
  disabled,
}: {
  value: string;
  onChange: (v: string) => void;
  options: Option[];
  label?: string;
  placeholder?: string;
  id?: string;
  style?: CSSProperties;
  /** added to the box's own class */
  className?: string;
  /** the box's tooltip */
  title?: string;
  disabled?: boolean;
}) {
  const layer = usePositioner();
  const font = useBoxFont();
  return (
    // `items` gives the box the chosen option's label; "" is a value like any other
    <BSelect.Root value={value} onValueChange={(v) => onChange(v ?? "")} items={options.map((o) => ({ value: o.value, label: o.label }))} disabled={disabled} onOpenChange={font.onOpenChange}>
      <BSelect.Trigger ref={font.ref} className={className ? `select ${className}` : "select"} aria-label={label} id={id} style={style} title={title}>
        <BSelect.Value className="select-value" placeholder={placeholder} />
        <BSelect.Icon className="select-icon">
          <ChevronDown size={14} />
        </BSelect.Icon>
      </BSelect.Trigger>
      <BSelect.Portal>
        {/* under the box, as a list (not over it, with the chosen option on the box) */}
        <BSelect.Positioner className={layer} side="bottom" align="start" sideOffset={4} alignItemWithTrigger={false}>
          <BSelect.Popup className="select-menu" style={font.style}>
            {groups(options).map(([group, opts], gi) =>
              group ? (
                <BSelect.Group key={group}>
                  {gi > 0 && <BSelect.Separator className="dropdown-sep" />}
                  <BSelect.GroupLabel className="select-label">{group}</BSelect.GroupLabel>
                  {opts.map(item)}
                </BSelect.Group>
              ) : (
                opts.map(item)
              ),
            )}
          </BSelect.Popup>
        </BSelect.Positioner>
      </BSelect.Portal>
    </BSelect.Root>
  );
}

type Choice = { value: string; label: string; group?: string };

/**
 * A select box with a filter: for lists too long to scan. Typing narrows the
 * options, the arrows move, Enter takes the highlighted one (the first match).
 * `typed`: what is typed and no option says, when it may be taken as it is (a commit's SHA).
 */
export function Combobox({
  value,
  onChange,
  options,
  label,
  placeholder,
  filter,
  typed,
  none,
  style,
  className,
  title,
  autoFocus,
}: {
  value: string;
  onChange: (v: string) => void;
  options: Choice[];
  label: string;
  /** in the box while nothing is chosen, and in the filter's while nothing is typed */
  placeholder?: string;
  filter?: string;
  typed?: (q: string) => Choice | undefined;
  /** said by a list without a single option, while nothing is typed */
  none?: string;
  style?: CSSProperties;
  /** added to the box's own class */
  className?: string;
  /** the box's tooltip */
  title?: string;
  autoFocus?: boolean;
}) {
  const { t } = useTranslation();
  const layer = usePositioner();
  // the items are the options themselves: the box shows the chosen one's label,
  // the filter matches labels; a value no option has shows as it is
  const chosen = options.find((o) => o.value === value) ?? { value, label: value };
  const font = useBoxFont();
  const [query, setQuery] = useState("");
  const q = query.trim();
  const own = q && !options.some((o) => o.value === q) ? typed?.(q) : undefined;
  const all = own ? [...options, own] : options;
  const grouped = all.some((o) => o.group);
  const one = (o: Choice) => (
    <BCombobox.Item key={o.value} value={o} className="select-item">
      <BCombobox.ItemIndicator className="select-check">
        <Check size={14} />
      </BCombobox.ItemIndicator>
      {o.label}
    </BCombobox.Item>
  );
  return (
    <BCombobox.Root
      items={grouped ? groups(all).map(([group, items]) => ({ value: group ?? "", items })) : all}
      value={chosen}
      onValueChange={(o: Choice | null) => o && onChange(o.value)}
      onInputValueChange={setQuery}
      itemToStringLabel={(o: Choice) => o.label}
      isItemEqualToValue={(a: Choice, b: Choice) => a.value === b.value}
      // the first match is highlighted as you type: Enter takes it
      autoHighlight
      onOpenChange={font.onOpenChange}
    >
      <BCombobox.Trigger ref={font.ref} className={className ? `select ${className}` : "select"} aria-label={label} style={style} title={title} autoFocus={autoFocus}>
        <BCombobox.Value>
          {(o: Choice | null) => (o?.value || !placeholder ? <span className="select-value">{o?.label}</span> : <span className="select-value none">{placeholder}</span>)}
        </BCombobox.Value>
        <BCombobox.Icon className="select-icon">
          <ChevronDown size={14} />
        </BCombobox.Icon>
      </BCombobox.Trigger>
      <BCombobox.Portal>
        <BCombobox.Positioner className={layer} side="bottom" align="start" sideOffset={4}>
          <BCombobox.Popup className="select-menu combo" aria-label={label} style={font.style}>
            <BCombobox.Input type="search" placeholder={filter ?? t("select.filter")} aria-label={t("select.filter_label", { name: label })} {...AS_TYPED} />
            <BCombobox.Empty className="combo-empty">{(!q && none) || t("select.empty")}</BCombobox.Empty>
            <BCombobox.List className="combo-list">
              {grouped
                ? (g: { value: string; items: Choice[] }) => (
                    <BCombobox.Group key={g.value} items={g.items}>
                      <BCombobox.GroupLabel className="select-label">{g.value}</BCombobox.GroupLabel>
                      <BCombobox.Collection>{one}</BCombobox.Collection>
                    </BCombobox.Group>
                  )
                : one}
            </BCombobox.List>
          </BCombobox.Popup>
        </BCombobox.Positioner>
      </BCombobox.Portal>
    </BCombobox.Root>
  );
}

/**
 * A text field that suggests as you type, for one among many (a person, a group): `items` are
 * the server's answer for what is typed, shown as they come. The first is highlighted; Enter or
 * a click puts its `itemValue` in the field, and the next Enter sends the form. A suggestion
 * fills the field, it does not gate it: what is typed stays valid. Without `empty` (another
 * server's answer, slow or refused at times), the list is closed while there is nothing in it.
 */
export function Suggest<T>({
  value,
  onChange,
  items,
  itemValue,
  render,
  placeholder,
  empty,
  loading,
  label,
  autoFocus,
}: {
  value: string;
  onChange: (v: string) => void;
  items: T[];
  /** what an item puts in the field; its key too */
  itemValue: (item: T) => string;
  render: (item: T) => ReactNode;
  placeholder?: string;
  /** said when nothing matches */
  empty?: string;
  /** the first answer is on its way */
  loading?: boolean;
  /** its name, when no label holds it */
  label?: string;
  autoFocus?: boolean;
}) {
  const { t } = useTranslation();
  const layer = usePositioner();
  const font = useBoxFont<HTMLInputElement>();
  // an open list hides the rest of the page from assistive tech: never for an empty one
  const [wanted, setWanted] = useState(false);
  const open = empty === undefined ? wanted && items.length > 0 : undefined;
  return (
    <BAutocomplete.Root
      open={open}
      items={items}
      value={value}
      onValueChange={(v) => onChange(v)}
      itemToStringValue={itemValue}
      // the server's answer as it is: it matched what is typed
      filter={null}
      autoHighlight
      openOnInputClick
      onOpenChange={(opens) => {
        setWanted(opens);
        font.onOpenChange(opens);
      }}
    >
      <BAutocomplete.Input ref={font.ref} placeholder={placeholder} autoComplete="off" aria-label={label} autoFocus={autoFocus} onBlur={() => open === false && setWanted(false)} {...AS_TYPED} />
      <BAutocomplete.Portal>
        <BAutocomplete.Positioner className={layer} side="bottom" align="start" sideOffset={4}>
          <BAutocomplete.Popup className={`select-menu suggest${empty === undefined ? " quiet" : ""}`} style={font.style}>
            <BAutocomplete.Empty className="combo-empty">{loading ? t("select.searching") : empty}</BAutocomplete.Empty>
            <BAutocomplete.List>
              {(item: T) => (
                <BAutocomplete.Item key={itemValue(item)} value={item} className="select-item suggest-item">
                  {render(item)}
                </BAutocomplete.Item>
              )}
            </BAutocomplete.List>
          </BAutocomplete.Popup>
        </BAutocomplete.Positioner>
      </BAutocomplete.Portal>
    </BAutocomplete.Root>
  );
}

/** An on/off switch with its label; `title`: its tip, why it cannot be flipped. */
export function Switch({ checked, onChange, children, disabled, title }: { checked: boolean; onChange: (v: boolean) => void; children: ReactNode; disabled?: boolean; title?: string }) {
  return (
    <label className="switch-row" title={title}>
      <BSwitch.Root className="switch" checked={checked} onCheckedChange={(v) => onChange(v)} disabled={disabled}>
        <BSwitch.Thumb className="switch-thumb" />
      </BSwitch.Root>
      <span>{children}</span>
    </label>
  );
}

/** The chosen segment's place and width, in pixels, where the segments are not one width: the room
 *  is short, and a word longer than its share of it (Fast-forward) keeps its own (styles.css). */
function useUneven(at: number, count: number) {
  const box = useRef<HTMLDivElement>(null);
  const [own, setOwn] = useState<{ x: number; w: number } | null>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const cells = Array.from(el.querySelectorAll<HTMLElement>(".segment"));
    const measure = () => {
      const on = cells[at];
      const even = cells.every((c) => Math.abs(c.offsetWidth - cells[0].offsetWidth) < 2);
      // from the pill's own start, the control's padding
      const next = on && !even ? { x: on.offsetLeft - cells[0].offsetLeft, w: on.offsetWidth } : null;
      setOwn((was) => (was?.x === next?.x && was?.w === next?.w ? was : next));
    };
    measure();
    // its room changes, or its font comes
    const sizes = new ResizeObserver(measure);
    cells.forEach((c) => sizes.observe(c));
    return () => sizes.disconnect();
  }, [at, count]);
  return { box, own };
}

/** One choice among a few, shown side by side: radios (one is always chosen). */
export function Segmented<T extends string>({ value, onChange, options, label }: { value: T; onChange: (v: T) => void; options: (Option & { value: T })[]; label: string }) {
  const at = options.findIndex((o) => o.value === value);
  const { box, own } = useUneven(at, options.length);
  // the pill slides from a choice to the next, not to its place as the page comes
  const [chose, setChose] = useState(false);
  return (
    <RadioGroup
      ref={box}
      className="segmented"
      aria-label={label}
      value={value}
      onValueChange={(v) => {
        setChose(true);
        onChange(v as T);
      }}
      // where the pill of the chosen segment stands; it slides to the next one (styles.css)
      style={{ "--n": options.length, "--at": Math.max(at, 0), ...(own && { "--x": `${own.x}px`, "--w": `${own.w}px` }) } as CSSProperties}
      data-none={at < 0 ? "" : undefined}
      data-uneven={own ? (chose ? "slides" : "") : undefined}
    >
      {options.map((o) => (
        <Radio.Root key={o.value} value={o.value} className="segment" disabled={o.disabled} title={typeof o.hint === "string" ? o.hint : undefined}>
          {/* the label in bold, hidden, holds the width: choosing a segment does not resize the control */}
          <span className="segment-width" aria-hidden="true">
            {o.label}
          </span>
          <span>{o.label}</span>
        </Radio.Root>
      ))}
    </RadioGroup>
  );
}

/** Radio cards: a few options, each with a line of detail under its name. Enter sends their form, as on
 *  any field. */
export function Choices<T extends string>({ value, onChange, options, label }: { value: T; onChange: (v: T) => void; options: (Option & { value: T })[]; label: string }) {
  return (
    <RadioGroup
      className="choices"
      aria-label={label}
      value={value}
      onValueChange={(v) => onChange(v as T)}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.closest("form")?.requestSubmit();
      }}
    >
      {options.map((o) => (
        <Radio.Root key={o.value} value={o.value} className="choice" disabled={o.disabled}>
          <span className="choice-label">{o.label}</span>
          {o.hint && <span className="choice-hint">{o.hint}</span>}
        </Radio.Root>
      ))}
    </RadioGroup>
  );
}

/** What it says, or why not now, while it is `shut`: `unless` in its place, both there and one hidden, so
 *  that nothing moves from one to the other. */
type Shuts = { unless?: string; shut?: boolean };
/** A line of `Boxes`: what its boxes are about (its icon, its name, what that covers), then the boxes. `one`:
 *  one of them is chosen, not as many as one likes. A line is shut with all its boxes, or a box alone. `why`:
 *  what a box may come ticked with; `came`: it did. */
export type BoxLine = Shuts & {
  icon: ReactNode;
  name: string;
  about: string;
  one?: boolean;
  boxes: (Shuts & { label: string; hint: string; checked: boolean; onChange: (on: boolean) => void; disabled?: boolean; why?: string; came?: boolean })[];
};

const either = (says: string, { unless, shut }: Shuts) =>
  unless ? (
    <span className="either">
      <span className={shut ? "away" : undefined}>{says}</span>
      <span className={shut ? undefined : "away"}>{unless}</span>
    </span>
  ) : (
    says
  );

/** Boxes to tick, as cards three to a line, each with whom it is for: all of them always there, at their
 *  place, whatever is ticked. */
export function Boxes({ lines }: { lines: BoxLine[] }) {
  const id = useId();
  return (
    <div className="boxes">
      {lines.map((l) => (
        <fieldset key={l.name} role={l.one ? "radiogroup" : undefined}>
          <legend>
            {l.icon}
            {l.name} <small>{either(l.about, l)}</small>
          </legend>
          <div className="box-line">
            {l.boxes.map((b) => (
              <label key={b.label} className={`choice box${b.came ? " came" : ""}`} title={b.came ? b.why : undefined}>
                <input
                  type={l.one ? "radio" : "checkbox"}
                  name={l.one ? id : undefined}
                  checked={b.checked}
                  disabled={l.shut || b.shut || b.disabled}
                  onChange={(e) => b.onChange(e.target.checked)}
                />
                <span className="choice-label">{b.label}</span>
                <span className="choice-hint">{either(b.hint, b)}</span>
                {b.why && <span className="box-why">{b.why}</span>}
              </label>
            ))}
          </div>
        </fieldset>
      ))}
    </div>
  );
}

/** An entry of a `Menu`: an action, a page to open (`to`: a link, which opens in a new tab too), a file to
 *  download (`href`), one to come (`soon`: what it says at its end; greyed, and read as unavailable), or a rule. */
export type MenuItem =
  | { label: ReactNode; icon?: ReactNode; onSelect: () => void; danger?: boolean; disabled?: boolean }
  | { label: ReactNode; icon?: ReactNode; to: string }
  | { label: ReactNode; icon?: ReactNode; href: string }
  | { label: ReactNode; icon?: ReactNode; soon: string }
  | "separator";

/** A dropdown menu opened by `trigger` (a button, or a component that passes its props and ref to one),
 *  under a `title` where its entries alone don't say what they do. */
export function Menu({ trigger, items, align = "end", title }: { trigger: ReactElement; items: MenuItem[]; align?: "start" | "end"; title?: string }) {
  const layer = usePositioner();
  const entries = items.map((it, i) =>
    it === "separator" ? (
      <BMenu.Separator key={i} className="dropdown-sep" />
    ) : "to" in it ? (
      <BMenu.LinkItem key={i} className="dropdown-item" closeOnClick render={<Link to={it.to} />}>
        {it.icon}
        {it.label}
      </BMenu.LinkItem>
    ) : "href" in it ? (
      <BMenu.LinkItem key={i} className="dropdown-item" closeOnClick href={it.href}>
        {it.icon}
        {it.label}
      </BMenu.LinkItem>
    ) : "soon" in it ? (
      <BMenu.Item key={i} className="dropdown-item" disabled>
        {it.icon}
        <span className="grow">{it.label}</span>
        <span className="small">{it.soon}</span>
      </BMenu.Item>
    ) : (
      <BMenu.Item key={i} className={`dropdown-item ${it.danger ? "danger" : ""}`} onClick={() => it.onSelect()} disabled={it.disabled}>
        {it.icon}
        {it.label}
      </BMenu.Item>
    ),
  );
  return (
    <BMenu.Root modal={false}>
      <BMenu.Trigger render={trigger} />
      <BMenu.Portal>
        <BMenu.Positioner className={layer} align={align} sideOffset={6}>
          <BMenu.Popup className="dropdown">
            {title ? (
              <BMenu.Group>
                <BMenu.GroupLabel className="select-label">{title}</BMenu.GroupLabel>
                {entries}
              </BMenu.Group>
            ) : (
              entries
            )}
          </BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.Root>
  );
}

/** A row's actions under its ⋯ (a list's or a table's row): a `Menu`, its button named after the row. */
export function RowActions({ name, items }: { name: string; items: MenuItem[] }) {
  const { t } = useTranslation();
  return (
    <Menu
      trigger={
        <button type="button" className="icon-btn bordered" aria-label={t("select.actions_for", { name })} title={t("select.actions")}>
          <MoreHorizontal size={15} />
        </button>
      }
      items={items}
    />
  );
}

/** A floating panel opened by `trigger` (a button, or a component that passes its props and ref to one). */
export function Popover({
  trigger,
  children,
  align = "end",
  label,
  open,
  onOpenChange,
}: {
  trigger: ReactElement;
  children: ReactNode;
  align?: "start" | "end";
  label?: string;
  /** Controlled: set both to open and close it from the content. */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const layer = usePositioner();
  return (
    <BPopover.Root open={open} onOpenChange={onOpenChange && ((o) => onOpenChange(o))}>
      <BPopover.Trigger render={trigger} />
      <BPopover.Portal>
        <BPopover.Positioner className={layer} align={align} sideOffset={6}>
          <BPopover.Popup className="popover" aria-label={label}>
            {children}
          </BPopover.Popup>
        </BPopover.Positioner>
      </BPopover.Portal>
    </BPopover.Root>
  );
}
