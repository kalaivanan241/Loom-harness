# List views

Every DocType's list can be seen in more than one way. The tabs above a
list are its **views**: *All* (the plain table), then the views shared with
everyone, then your own. **＋** makes a new one.

| Type | Shows | Set up with |
|---|---|---|
| **Table** | rows and columns | the columns |
| **Board** | a column for each value of a field, with a card per record | *Columns by* a Select, Link, Check or Data field (or *Created by*); the fields on each card; whether to hide empty columns |
| **Gallery** | cards in a grid, each with a picture | the *Picture* (an Attach Image field), the fields on each card, the card size |
| **Timeline** | a bar per record, from one date to another | *Starts on* and *Ends on* (Date or Datetime fields), optional *Lanes by* and *Colour by* (a Select field), the zoom it opens at |

Each view also keeps **filters and sort**. A new view takes the list's
current ones; when you change them while a view is open, *Save to "…"*
stores them in it.

## Boards

Drag a card to another column, or use its **⋯ → Move to**, to change that
field on the record. It needs write permission on the DocType; submitted
documents and read-only fields can't be moved. If the change is refused
(a script's validation, permissions) the card goes back and the reason is
shown. Boards by a Link to User (or *Created by*) show each person's
initials.

## Timelines

Week, Month and Quarter zoom, *Today* jumps to today, and a red line marks
it. A record without the start date isn't drawn (the count is shown); one
without an end date is one day long. Click a bar to open the record.

## Shared and personal views

- **Shared** views belong to the DocType: everyone who can read it sees them.
  Only System Managers make, change or delete them (*Share with everyone*
  in the view's settings).
- **Personal** views are yours alone. Anyone who can read the DocType can
  make them, and **Duplicate as my own** copies a shared view to change it.
- **Open first**: one shared view can open first for everyone, and each
  person can pick their own, which wins.

Views show at most the first 500 matching records on boards, galleries and
timelines; filter the list to narrow it.

## API

| Route | |
|---|---|
| `GET /api/list-views/:doctype` | the shared views and yours: `id`, `name`, `kind`, `config`, `shared`, `owner`, `is_default`, `position`, `editable` |
| `POST /api/list-views/:doctype` | `{ name, kind, config, shared, is_default }`; `shared` needs a System Manager |
| `PUT /api/list-views/:doctype/:id` | the same body, replacing the view |
| `DELETE /api/list-views/:doctype/:id` | |

`kind` is `table`, `board`, `gallery` or `timeline`. `config` holds
`filters`, `sort_field`, `sort_order`, and per kind: `columns`; `group_by`,
`card_fields`, `hide_empty`; `image_field`, `card_size`; `start_field`,
`end_field`, `group_by`, `color_by`, `scale`. Every field named is checked
against the DocType (a board's `group_by` must be Select, Link, Check or
Data; a timeline's dates Date or Datetime; a picture Attach Image or
Attach). Names are unique among the views a person sees.

Views are stored in `__list_view`. Personal views saved before this (in
user settings, `list_view:<doctype>`) move there once when the server
starts.
