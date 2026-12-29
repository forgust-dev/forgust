import { api, type S } from "../../api/client";

/** Whether the releases made in a project from now on are immutable (one of its settings). */
export const immutableReleasesQuery = (id: number) => ({
  queryKey: ["immutable-releases", id],
  queryFn: () => api.get<S["ImmutableReleases"]>(`/projects/${id}/immutable_releases`),
});
