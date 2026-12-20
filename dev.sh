#!/bin/sh
# Runs the app at http://localhost:3000 with the Strava credentials from .env.
# Tokens land in ./tokens. Fake a webhook event (this really hides the ride if it's short):
#   curl localhost:3000/webhook -H 'content-type: application/json' \
#     -d '{"object_type":"activity","aspect_type":"create","object_id":<activity id>,"owner_id":<athlete id>}'
set -a
. ./.env
set +a
DOMAIN=localhost:3000 exec cargo run
