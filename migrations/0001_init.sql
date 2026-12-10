-- Spots schema v1. Applied by db::migrate, tracked with PRAGMA user_version.
-- Until the first release, edit this file instead of adding 0002.

create table projects (
  id          text primary key,          -- orca project id 'github:owner/repo', or 'local:<key>'
  key         text not null unique,      -- 'SHO'
  name        text not null,
  color       text,
  icon_url    text,
  from_orca   integer not null default 0,
  archived_at integer,                   -- set when the project disappears from Orca; never deleted
  created_at  integer not null
);

create table issues (
  id          integer primary key,
  key         text not null,             -- project key, or 'SPOT' for cross-project / no project
  number      integer not null,          -- per-key counter; 'SHO-12' never changes once given
  title       text not null,
  description text not null default '',
  status      text not null default 'todo'
              check (status in ('backlog','todo','in_progress','in_review','done','canceled')),
  priority    integer not null default 0 check (priority between 0 and 4), -- 0 none, 1 urgent .. 4 low
  assignee    text,
  parent_id   integer references issues(id) on delete set null,
  position    real not null,             -- manual order within a board column
  created_by  text,
  created_at  integer not null,
  updated_at  integer not null,
  completed_at integer,
  unique (key, number)
);
create index issues_status on issues(status);

-- Last number handed out per key, so a deleted SHO-5 is never reissued.
create table counters (
  key  text primary key,
  last integer not null
);
create index issues_parent on issues(parent_id);

create table issue_projects (
  issue_id   integer not null references issues(id) on delete cascade,
  project_id text    not null references projects(id),
  primary key (issue_id, project_id)
);
create index issue_projects_project on issue_projects(project_id);

create table labels (
  id    integer primary key,
  name  text not null unique,
  color text not null
);

create table issue_labels (
  issue_id integer not null references issues(id) on delete cascade,
  label_id integer not null references labels(id) on delete cascade,
  primary key (issue_id, label_id)
);

create table blocks (
  blocker_id integer not null references issues(id) on delete cascade,
  blocked_id integer not null references issues(id) on delete cascade,
  primary key (blocker_id, blocked_id),
  check (blocker_id <> blocked_id)
);
create index blocks_blocked on blocks(blocked_id);

create table orca_links (
  issue_id     integer not null references issues(id) on delete cascade,
  worktree_key text    not null,         -- Orca identity.key, e.g. 'wt2:local:<uuid>'
  project_id   text    not null,
  orca_status  text,                     -- last workspaceStatus pushed or seen (stops sync loops)
  pr_number    integer,
  archived     integer not null default 0,
  primary key (issue_id, worktree_key)
);
create index orca_links_worktree on orca_links(worktree_key);

create table views (
  id     integer primary key,
  name   text not null unique,
  filter text not null                   -- JSON Filter, same shape as CLI flags and API params
);

create virtual table issues_fts using fts5(title, description, content='issues', content_rowid='id');

create trigger issues_fts_insert after insert on issues begin
  insert into issues_fts(rowid, title, description) values (new.id, new.title, new.description);
end;
create trigger issues_fts_delete after delete on issues begin
  insert into issues_fts(issues_fts, rowid, title, description) values ('delete', old.id, old.title, old.description);
end;
create trigger issues_fts_update after update of title, description on issues begin
  insert into issues_fts(issues_fts, rowid, title, description) values ('delete', old.id, old.title, old.description);
  insert into issues_fts(rowid, title, description) values (new.id, new.title, new.description);
end;
