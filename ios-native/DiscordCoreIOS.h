#ifndef DiscordCoreIOS_h
#define DiscordCoreIOS_h

char *discord_fetch_guilds(const char *token);
char *discord_fetch_channels(const char *token, const char *guild_id);
char *discord_fetch_messages(const char *token, const char *channel_id, int limit);
char *discord_send_message(const char *token, const char *channel_id, const char *content);
void discord_free_string(char *s);

#endif
