/** What a link asks access for: its box comes ticked. */
export type Give = "pull_code" | "pull_images" | "pull_packages";

/** The address that opens the Give access window on it: from the Clone menu, the registries. Apart from
 *  the window, which only the settings load. */
export const giveAccessLink = (web: string, what: Give) => `${web}/-/settings/machine_access?give=${what}`;
