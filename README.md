mute all strava rides shorter than 7km

In your Strava API app settings, set the Authorization Callback Domain to `<domain>`.

```sh
docker run -d --restart unless-stopped -p 127.0.0.1:<host port>:3000 -v /srv/strava:/data -e STRAVA_CLIENT_ID=<client id> -e STRAVA_CLIENT_SECRET=<client secret> -e STRAVA_VERIFY_TOKEN=plsfortheloveofgodletmelogmyrideswithoutspammingmyfriends -e DOMAIN=<domain> ghcr.io/winstonallo/strava:latest
```

Then open `https://<domain>` and click "Connect with Strava".
