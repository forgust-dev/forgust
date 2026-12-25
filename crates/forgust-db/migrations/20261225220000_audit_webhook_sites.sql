-- A webhook's whole address can be a secret (a chat app's lets whoever has it
-- post there): the audit log keeps its site alone. Earlier rows lose the rest,
-- read as leniently as a URL is (spaces before it, any slashes); one that still
-- does not read as an address goes.
UPDATE audit_events
   SET details = CASE
           WHEN details ->> 'url' ~* '^[[:cntrl:][:space:]]*https?:[/\\]*[^/\\?#]'
           THEN jsonb_set(details, '{url}', to_jsonb(regexp_replace(
                    details ->> 'url', '^[[:cntrl:][:space:]]*(https?):[/\\]*([^/\\?#]*@)?([^/\\?#]*).*$', '\1://\3', 'i')))
           ELSE details - 'url'
       END
 WHERE action = 'webhook_added' AND details ? 'url';
