-- Continue the v1 fixture as a v2 store. Event sequences span both tasks.
PRAGMA user_version = 2;
INSERT INTO store_epochs VALUES (11, NULL, 'upgraded');
INSERT INTO tasks VALUES (1, 1, 1, 'run', 1, 1, 1), (2, 2, 2, 'run', 1, 1, 2);
INSERT INTO executions VALUES (1, 1, 1, 5, 6, 1), (2, 2, 1, 5, 6, 1);
INSERT INTO claims VALUES (1, 1, 1), (2, 2, 2);
INSERT INTO outbox (execution_id, kind, state) VALUES (1, 'create', 'ready'), (2, 'create', 'ready');

-- Task 1 retires attempt 2, dispatches attempt 8, then finds a writer on 2.
INSERT INTO attempts VALUES (1, 2, 1, 1, 5, 6, 1, 1);
UPDATE outbox SET state='dispatching', last_attempt=2 WHERE effect_id=1;
UPDATE outbox SET state='uncertain' WHERE effect_id=1;
INSERT INTO evidence (execution_id, attempt, source, source_id, kind, proof)
VALUES (1, 2, 'projection', 5, 'not_applied', 'complete_inventory');
UPDATE outbox SET state='ready' WHERE effect_id=1;
INSERT INTO attempts VALUES (1, 8, 1, 1, 5, 6, 2, 0), (2, 1, 2, 1, 5, 6, 1, 0);
UPDATE outbox SET state='dispatching', last_attempt=8 WHERE effect_id=1;
UPDATE outbox SET state='dispatching', last_attempt=1 WHERE effect_id=2;
INSERT INTO bindings (binding_id, execution_id, attempt, instance_id, instance_epoch)
VALUES (9, 1, 2, 5, 6), (10, 1, 8, 5, 6), (11, 1, 8, 5, 6);
INSERT INTO evidence (execution_id, attempt, source, source_id, kind, binding_id)
VALUES (1, 2, 'projection', 7, 'bound', 9), (1, 8, 'projection', 8, 'bound', 10),
       (1, 8, 'projection', 10, 'bound', 11);
UPDATE outbox SET state='confirmed', result='applied', binding_id=10 WHERE effect_id=1;
INSERT INTO quarantines VALUES (1, 2, 1, 2), (1, 8, 3, 4);
INSERT INTO inventories (execution_id, attempt, status, revision)
VALUES (1, 2, 'pending', 9), (1, 8, 'pending', 9);

-- The conflicting writer on 8 is a same-attempt quarantine. A later stop
-- delivery must not make 8 look like a historical create.
UPDATE tasks SET desired='removed', control_version=2, revision=9, updated_seq=11 WHERE task_id=1;
UPDATE tasks SET revision=2, updated_seq=9 WHERE task_id=2;
INSERT INTO outbox (execution_id, kind, state, binding_id)
VALUES (1, 'stop', 'ready', 9), (1, 'stop', 'ready', 10), (1, 'stop', 'ready', 11);
INSERT INTO attempts VALUES (1, 12, 3, 1, 5, 6, 1, 0);
UPDATE outbox SET state='confirmed', result='applied', last_attempt=12 WHERE effect_id=3;

UPDATE event_cursor SET high_water=11;
INSERT INTO events VALUES
    (1, 1, 1, 1, 'create',      'run',     'ready'),
    (2, 2, 1, 1, 'create',      'run',     'ready'),
    (3, 1, 2, 1, 'dispatch',    'run',     'dispatching'),
    (4, 1, 3, 1, 'uncertain',   'run',     'uncertain'),
    (5, 1, 4, 1, 'not_applied', 'run',     'ready'),
    (6, 1, 5, 1, 'dispatch',    'run',     'dispatching'),
    (7, 1, 6, 1, 'quarantine',  'run',     'dispatching'),
    (8, 1, 7, 1, 'bound',       'run',     'bound'),
    (9, 2, 2, 1, 'dispatch',    'run',     'dispatching'),
    (10, 1, 8, 1, 'quarantine', 'run',     'quarantined'),
    (11, 1, 9, 2, 'remove',     'removed', 'quarantined');
