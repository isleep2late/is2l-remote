import 'dart:typed_data';

import 'package:flutter/services.dart';
import 'package:get/get.dart';

import '../common.dart';
import 'model.dart';
import 'platform_model.dart';

class PhoneCameraModel {
  PhoneCameraModel._();
  static final PhoneCameraModel instance = PhoneCameraModel._();

  final MethodChannel _channel = const MethodChannel('is2l/camera');
  final RxBool sending = false.obs;
  bool front = true;
  WeakReference<FFI>? _ffi;
  bool _init = false;

  void startSession(FFI ffi) {
    if (!isAndroid) return;
    if (!_init) {
      _init = true;
      _channel.setMethodCallHandler(_onCall);
    }
    _ffi = WeakReference(ffi);
  }

  Future<void> endSession() async {
    if (!isAndroid) return;
    await stop();
    _ffi = null;
  }

  bool get supported {
    final ffi = _ffi?.target;
    if (!isAndroid || ffi == null) return false;
    return bind.sessionPeerSupportsPhoneCamera(sessionId: ffi.sessionId);
  }

  Future<void> start() async {
    String? result;
    try {
      result = await _channel.invokeMethod<String>('start', {'front': front});
    } catch (e) {
      result = 'error';
    }
    if (result == 'ok') {
      sending.value = true;
    } else if (result == 'permission') {
      showToast(translate('Allow the camera, then choose this again'));
    } else if (result == 'no_camera') {
      showToast(translate('No camera found'));
    } else {
      showToast(translate('Failed'));
    }
  }

  Future<void> stop() async {
    if (!sending.value) return;
    sending.value = false;
    try {
      await _channel.invokeMethod('stop');
    } catch (_) {}
    _sendEnd();
  }

  Future<void> toggle() => sending.value ? stop() : start();

  Future<void> switchCamera() async {
    front = !front;
    if (sending.value) {
      await start();
    }
  }

  void _sendEnd() {
    final ffi = _ffi?.target;
    if (ffi == null) return;
    bind.sessionSendCameraFrame(
        sessionId: ffi.sessionId,
        jpeg: Uint8List(0),
        width: 0,
        height: 0,
        end: true);
  }

  Future<dynamic> _onCall(MethodCall call) async {
    final ffi = _ffi?.target;
    if (call.method == 'frame') {
      if (!sending.value || ffi == null) return;
      final args = call.arguments as Map;
      bind.sessionSendCameraFrame(
          sessionId: ffi.sessionId,
          jpeg: args['jpeg'] as Uint8List,
          width: args['width'] as int,
          height: args['height'] as int,
          end: false);
    } else if (call.method == 'stopped') {
      if (sending.value) {
        sending.value = false;
        _sendEnd();
      }
    }
  }
}
