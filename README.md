Mute all bike rides under a set amount of km so you can stop spamming your friends' feeds!

<img width="802" height="768" alt="image" src="https://github.com/user-attachments/assets/2472ce91-e474-401c-b73d-688ea4d1de6b" />

In your Strava API app settings, set the Authorization Callback Domain to `<domain>`.

```sh
docker run -d --name strava --log-driver journald --restart unless-stopped -p <IP>:<host port>:3000 -v /srv/strava:/data -e STRAVA_CLIENT_ID=<client id> -e STRAVA_CLIENT_SECRET=<client secret> -e STRAVA_VERIFY_TOKEN=<some string you chose> -e DOMAIN=<domain> ghcr.io/winstonallo/strava:latest
```

Then open `https://<domain>` and hopefully figure it out by yourself!

Logs go to the host's journal, so they survive container updates: `journalctl CONTAINER_NAME=strava -f`.
