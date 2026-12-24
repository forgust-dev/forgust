/** What a machine is given access for: the choices of the Machine access form. */
export const PURPOSES = ["pull_code", "push_code", "pull_images", "push_images", "api", "other"] as const;
export type Purpose = (typeof PURPOSES)[number];

/** The address that opens that form on a purpose: from the Clone menu, the registry. Apart from
 *  the form, which only the settings load. */
export const giveAccessLink = (web: string, purpose: Purpose) => `${web}/-/settings/machine_access?give=${purpose}`;
