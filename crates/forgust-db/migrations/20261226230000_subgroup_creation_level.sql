-- Creating a subgroup needs Maintainer whatever the policy says: "developer" was accepted and
-- had no effect. It is refused now; the ones there say what they did.
UPDATE namespaces SET subgroup_creation_level = 40 WHERE subgroup_creation_level < 40;
