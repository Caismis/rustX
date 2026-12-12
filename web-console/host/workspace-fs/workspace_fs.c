/* POSIX descriptor operations missing from node:fs. Shared by Linux and macOS. */
#include <node_api.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include <uv.h>

static napi_value fail(napi_env env, const char *message) {
  napi_throw_error(env, NULL, message);
  return NULL;
}
#define CHECK(call) do { if ((call) != napi_ok) return fail(env, "Invalid workspace filesystem call"); } while (0)

static napi_value open_child(napi_env env, napi_callback_info info) {
  napi_value args[3], result;
  size_t count = 3, length;
  int32_t parent;
  bool directory;
  char name[4097];
  CHECK(napi_get_cb_info(env, info, &count, args, NULL, NULL));
  if (count != 3) return fail(env, "Expected directory descriptor, component and directory flag");
  CHECK(napi_get_value_int32(env, args[0], &parent));
  CHECK(napi_get_value_string_utf8(env, args[1], NULL, 0, &length));
  if (!length || length >= sizeof(name)) return fail(env, "Invalid path component");
  CHECK(napi_get_value_string_utf8(env, args[1], name, sizeof(name), &length));
  if (strlen(name) != length || strchr(name, '/') || !strcmp(name, ".") || !strcmp(name, "..")) return fail(env, "Invalid path component");
  CHECK(napi_get_value_bool(env, args[2], &directory));
  int fd = openat(parent, name, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC | (directory ? O_DIRECTORY : 0));
  if (fd < 0) {
    int error = errno;
    napi_throw_error(env, uv_err_name(uv_translate_sys_error(error)), strerror(error));
    return NULL;
  }
  if (napi_create_int32(env, fd, &result) != napi_ok) { close(fd); return fail(env, "Cannot return descriptor"); }
  return result;
}

/* Keep the same DIR across pages. POSIX directory positions are opaque and
 * cannot be transferred to another stream (including on macOS). */
typedef struct {
  DIR *dir;
  struct dirent *pending; /* valid until the next readdir on this stream */
} directory_stream;

static void finalize_directory(napi_env env, void *data, void *hint) {
  (void)env; (void)hint;
  directory_stream *stream = data;
  if (stream->dir) closedir(stream->dir);
  free(stream);
}

static napi_value open_directory(napi_env env, napi_callback_info info) {
  napi_value arg, result;
  size_t count = 1;
  int32_t fd;
  CHECK(napi_get_cb_info(env, info, &count, &arg, NULL, NULL));
  if (count != 1) return fail(env, "Expected directory descriptor");
  CHECK(napi_get_value_int32(env, arg, &fd));
  CHECK(napi_create_object(env, &result));
  directory_stream *stream = calloc(1, sizeof(*stream));
  if (!stream) return fail(env, "Cannot allocate directory stream");
  int copy = openat(fd, ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
  if (copy < 0 || !(stream->dir = fdopendir(copy))) {
    int error = errno;
    if (copy >= 0) close(copy);
    free(stream);
    return fail(env, strerror(error));
  }
  if (napi_wrap(env, result, stream, finalize_directory, NULL, NULL) != napi_ok) {
    finalize_directory(env, stream, NULL);
    return fail(env, "Cannot return directory stream");
  }
  return result;
}

static napi_value close_directory(napi_env env, napi_callback_info info) {
  napi_value arg, result;
  size_t count = 1;
  void *data;
  CHECK(napi_get_cb_info(env, info, &count, &arg, NULL, NULL));
  if (count != 1) return fail(env, "Expected directory stream");
  CHECK(napi_unwrap(env, arg, &data));
  directory_stream *stream = data;
  if (stream->dir) closedir(stream->dir);
  stream->dir = NULL;
  CHECK(napi_get_undefined(env, &result));
  return result;
}

static napi_value entries(napi_env env, napi_callback_info info) {
  napi_value arg, result, rows, more;
  size_t count = 1;
  void *data;
  CHECK(napi_get_cb_info(env, info, &count, &arg, NULL, NULL));
  if (count != 1) return fail(env, "Expected directory stream");
  CHECK(napi_unwrap(env, arg, &data));
  directory_stream *stream = data;
  if (!stream->dir) return fail(env, "Closed directory stream");
  CHECK(napi_create_object(env, &result));
  CHECK(napi_create_array(env, &rows));
  unsigned int index = 0;
  for (;;) {
    errno = 0;
    struct dirent *entry = stream->pending ? stream->pending : readdir(stream->dir);
    stream->pending = NULL;
    if (!entry) {
      if (errno) return fail(env, strerror(errno));
      break;
    }
    if (!strcmp(entry->d_name, ".") || !strcmp(entry->d_name, "..")) continue;
    if (index == 128) { stream->pending = entry; break; }
    struct stat st;
    if (fstatat(dirfd(stream->dir), entry->d_name, &st, AT_SYMLINK_NOFOLLOW)) return fail(env, strerror(errno));
    napi_value row, name, directory, link;
    CHECK(napi_create_object(env, &row));
    CHECK(napi_create_buffer_copy(env, strlen(entry->d_name), entry->d_name, NULL, &name));
    CHECK(napi_get_boolean(env, S_ISDIR(st.st_mode), &directory));
    CHECK(napi_get_boolean(env, S_ISLNK(st.st_mode), &link));
    CHECK(napi_set_named_property(env, row, "name", name));
    CHECK(napi_set_named_property(env, row, "directory", directory));
    CHECK(napi_set_named_property(env, row, "link", link));
    CHECK(napi_set_element(env, rows, index++, row));
  }
  CHECK(napi_get_boolean(env, stream->pending != NULL, &more));
  CHECK(napi_set_named_property(env, result, "entries", rows));
  CHECK(napi_set_named_property(env, result, "more", more));
  return result;
}

static napi_value init(napi_env env, napi_value exports) {
  napi_property_descriptor methods[] = {
    {"openChild", NULL, open_child, NULL, NULL, NULL, napi_default, NULL},
    {"openDirectory", NULL, open_directory, NULL, NULL, NULL, napi_default, NULL},
    {"closeDirectory", NULL, close_directory, NULL, NULL, NULL, napi_default, NULL},
    {"entries", NULL, entries, NULL, NULL, NULL, napi_default, NULL}
  };
  CHECK(napi_define_properties(env, exports, sizeof(methods) / sizeof(methods[0]), methods));
  return exports;
}
NAPI_MODULE(NODE_GYP_MODULE_NAME, init)
