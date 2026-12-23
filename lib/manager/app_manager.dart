import 'dart:async';
import 'dart:math' as math;

import 'package:fl_clash/common/common.dart';
import 'package:fl_clash/common/system_dns.dart';
import 'package:fl_clash/enum/enum.dart';
import 'package:fl_clash/models/models.dart';
import 'package:fl_clash/providers/mitm.dart';
import 'package:fl_clash/providers/providers.dart';
import 'package:fl_clash/state.dart';
import 'package:fl_clash/ui/icons/icons.dart';
import 'package:fl_clash/ui/ui.dart';
import 'package:fl_clash/views/dashboard/widgets/current_outbound_toggle.dart';
import 'package:fl_clash/widgets/icon.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

class AppStateManager extends ConsumerStatefulWidget {
  final Widget child;

  const AppStateManager({super.key, required this.child});

  @override
  ConsumerState<AppStateManager> createState() => _AppStateManagerState();
}

class _AppStateManagerState extends ConsumerState<AppStateManager>
    with WidgetsBindingObserver {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    // A desktop build started to the tray mounts while hidden, and a paused
    // render never runs a post-frame callback.
    scheduleMicrotask(() {
      if (mounted) {
        _updateVisible(WidgetsBinding.instance.lifecycleState);
      }
    });
    ref.listenManual(configProvider, (prev, next) {
      if (prev != next) {
        ref.read(storeActionProvider.notifier).savePreferencesDebounce();
      }
    });
    ref.listenManual(groupsProvider, (prev, next) {
      if (prev != next) {
        unawaited(precacheTargetIcons(next.map((group) => group.icon)));
      }
    }, fireImmediately: true);
    ref.listenManual(iconSetsProvider, (_, next) {
      if (next.value case final iconSets?) {
        unawaited(
          precacheTargetIcons(iconSets.map((iconSet) => iconSet.cover)),
        );
      }
    }, fireImmediately: true);
    ref.listenManual(needUpdateGroupsProvider, (prev, next) {
      if (prev != next) {
        ref.read(proxiesActionProvider.notifier).updateGroupsDebounce();
      }
    });
    ref.listenManual(suspendProvider, (prev, next) {
      if (prev != next) {
        ref.read(setupActionProvider.notifier).syncSuspend();
      }
    });
    ref.listenManual(ignoredInboundsProvider, (_, next) {
      if (next != null) {
        _showIgnoredInbounds(next);
      }
    });
    if (system.isMacOS && !safeModeBuild) {
      unawaited(restoreLegacySystemDns());
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  void _showIgnoredInbounds(IgnoredInboundsNotice notice) {
    dialogs.showBanner(
      currentAppLocalizations.ignoredInbounds(notice.count),
      level: BannerLevel.warning,
      onTap: () => _editProfile(notice.profileId),
    );
  }

  void _editProfile(int profileId) {
    final context = rootNavigatorKey.currentContext;
    final profile = ref.read(profilesProvider).getProfile(profileId);
    if (context == null || profile == null) {
      return;
    }
    unawaited(navigationPort?.editProfile(context, profile));
  }

  void _updateVisible(AppLifecycleState? state) {
    ref.read(appVisibleProvider.notifier).shown = switch (state) {
      null || AppLifecycleState.resumed || AppLifecycleState.inactive => true,
      AppLifecycleState.hidden ||
      AppLifecycleState.paused ||
      AppLifecycleState.detached => false,
    };
  }

  @override
  Future<void> didChangeAppLifecycleState(AppLifecycleState state) async {
    _updateVisible(state);
    if (state == AppLifecycleState.resumed) {
      unawaited(ref.read(locationPermissionsProvider.notifier).refresh());
      // A certificate removed meanwhile stops decryption before the next start.
      if (ref.read(patchClashConfigProvider).mitm.enable) {
        unawaited(ref.read(mitmTrustStateProvider.notifier).refresh());
      }
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) {
          return;
        }
        ref.read(routeTrackerProvider.notifier).markResumed();
      });
    }
  }

  @override
  void didChangePlatformBrightness() {
    ref.read(themeActionProvider.notifier).updateBrightness();
  }

  @override
  Widget build(BuildContext context) {
    return widget.child;
  }
}

class AppEnvManager extends ConsumerWidget {
  final Widget child;

  const AppEnvManager({super.key, required this.child});

  String? _bannerMessage({required bool safeMode}) {
    if (safeMode) {
      return 'SAFE MODE';
    }
    if (!globalState.isPre) {
      return null;
    }
    return kDebugMode ? 'DEBUG' : globalState.appEnv.toUpperCase();
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final message = _bannerMessage(safeMode: ref.watch(safeModeProvider));
    if (message == null) {
      return child;
    }
    return Banner(
      message: message,
      location: BannerLocation.topEnd,
      child: child,
    );
  }
}

class _Sidebar extends ConsumerWidget {
  const _Sidebar({
    required this.items,
    required this.currentIndex,
    required this.viewMode,
    required this.onSelected,
  });

  final List<NavigationItem> items;
  final int currentIndex;
  final ViewMode viewMode;
  final void Function(int index) onSelected;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final canExpand = canExpandSidebar(viewMode);
    final sidebarExpanded = ref.watch(
      appSettingProvider.select((state) => state.sidebarExpanded),
    );
    final version = ref.watch(versionProvider);
    final windowControls = windowControlsOverSidebar(
      isMacOS: system.isMacOS,
      version: version,
    );
    final expanded = canExpand && sidebarExpanded;
    final inlineSwitch = !canExpand;
    void handleSelected(int index) {
      if (index == items.length) {
        ref.read(commonActionProvider.notifier).toggleRunning();
        return;
      }
      onSelected(index);
    }

    final sidebar = NavigationSidebar(
      destinations: [
        for (final item in items)
          SidebarDestination(glyph: item.glyph, label: item.label.label),
        if (inlineSwitch)
          SidebarDestination(
            glyph: AppGlyphs.power,
            label: context.appLocalizations.proxySwitch,
          ),
      ],
      selectedIndex: currentIndex,
      expanded: expanded,
      onSelected: handleSelected,
      onToggle: canExpand
          ? () {
              ref
                  .read(appSettingProvider.notifier)
                  .update(
                    (state) =>
                        state.copyWith(sidebarExpanded: !state.sidebarExpanded),
                  );
            }
          : null,
      windowControls: windowControls,
    );
    if (inlineSwitch) {
      return sidebar;
    }
    return Stack(
      children: [
        sidebar,
        _SidebarProxySwitch(
          itemCount: items.length,
          expanded: expanded,
          windowControls: windowControls,
        ),
      ],
    );
  }
}

class _SidebarProxySwitch extends ConsumerWidget {
  const _SidebarProxySwitch({
    required this.itemCount,
    required this.expanded,
    required this.windowControls,
  });

  final int itemCount;
  final bool expanded;
  final Size windowControls;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final appLocalizations = context.appLocalizations;
    final colorScheme = context.colorScheme;
    final running = ref.watch(isStartProvider);
    final paused = ref.watch(servicePausedProvider);
    final suspended = running && paused;
    final animate =
        ref.watch(androidServiceViewProvider.select((state) => state.animation)) ??
        running;
    const itemSize = 40.0;
    const itemGap = 4.0;
    const compactMin = 48.0;
    const expandedWidth = 220.0;
    const toggleGap = 8.0;
    const verticalInset = 4.0;
    const iconGap = 12.0;
    const itemShapeRadius = 10.0;
    final scaler = MediaQuery.textScalerOf(context);
    final labelFontSize = AppTextStyle.subheadline.size;
    final itemHeight =
        itemSize +
        scaler.scale(labelFontSize) -
        labelFontSize;
    final compactWidth = math.max(compactMin, windowControls.width);
    final sideInset = math.min(12.0, (compactWidth - itemSize) / 2);
    final iconInset = ((compactWidth - sideInset * 2) - 24.0) / 2;
    final expandedRowWidth = expandedWidth - sideInset * 2;
    final top =
        MediaQuery.paddingOf(context).top +
        windowControls.height +
        verticalInset +
        itemHeight +
        itemGap +
        toggleGap +
        itemCount * (itemHeight + itemGap);
    final overlay = WidgetStateProperty.fromMap({
      WidgetState.pressed: colorScheme.onSurface.withValues(alpha: 0.06),
      WidgetState.focused: colorScheme.onSurface.withValues(alpha: 0.1),
      WidgetState.hovered: colorScheme.onSurface.withValues(alpha: 0.04),
    });
    final labelStyle = AppTextStyle.subheadline
        .of(context)
        .copyWith(color: colorScheme.onSurface);
    return TweenAnimationBuilder<double>(
      tween: Tween(end: expanded ? 1.0 : 0.0),
      duration: const Duration(milliseconds: 250),
      curve: Easing.standard,
      builder: (context, progress, _) {
        final width =
            compactWidth + (expandedWidth - compactWidth) * progress;
        final labelOpacity = ((progress - 0.4) / 0.6).clamp(0.0, 1.0);
        final content = ClipRect(
          child: OverflowBox(
            alignment: AlignmentDirectional.centerStart,
            minWidth: expandedRowWidth,
            maxWidth: expandedRowWidth,
            child: SizedBox(
              width: expandedRowWidth,
              height: itemHeight,
              child: Row(
                children: [
                  SizedBox(width: iconInset),
                  SizedBox(
                    width: 24,
                    height: 24,
                    child: Center(
                      child: ExcludeSemantics(
                        child: AbsorbPointer(
                          child: OutboundStartToggle(
                            size: 28,
                            running: animate,
                            suspended: suspended,
                            elevated: false,
                          ),
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(width: iconGap),
                  Expanded(
                    child: Opacity(
                      opacity: labelOpacity,
                      alwaysIncludeSemantics: true,
                      child: Text(
                        appLocalizations.proxySwitch,
                        maxLines: 1,
                        softWrap: false,
                        overflow: TextOverflow.ellipsis,
                        style: labelStyle,
                      ),
                    ),
                  ),
                  const SizedBox(width: iconGap),
                ],
              ),
            ),
          ),
        );
        return Positioned(
          top: top,
          left: sideInset,
          width: width - sideInset * 2,
          height: itemHeight + itemGap,
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: itemGap / 2),
            child: Semantics(
              button: true,
              label: appLocalizations.proxySwitch,
              child: PressRegion(
                onTap: () =>
                    ref.read(commonActionProvider.notifier).toggleRunning(),
                shape: AppShape.all(itemShapeRadius),
                overlay: overlay,
                child: expanded
                    ? content
                    : Tooltip(
                        message: appLocalizations.proxySwitch,
                        child: content,
                      ),
              ),
            ),
          ),
        );
      },
    );
  }
}

class _SidePaddingRemoved extends StatelessWidget {
  const _SidePaddingRemoved({
    required this.left,
    required this.right,
    required this.child,
  });

  final bool left;
  final bool right;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    return MediaQuery.removePadding(
      context: context,
      removeLeft: left,
      removeRight: right,
      child: child,
    );
  }
}

class AppSidebarContainer extends ConsumerWidget {
  final Widget child;

  const AppSidebarContainer({super.key, required this.child});

  void _updateSideBarWidth(WidgetRef ref, double contentWidth) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      ref.read(sideWidthProvider.notifier).value =
          ref.read(viewSizeProvider.select((state) => state.width)) -
          contentWidth;
    });
  }

  void _handleToPage(WidgetRef ref, PageLabel pageLabel) {
    final focusNode = FocusManager.instance.primaryFocus;
    final focusContext = focusNode?.context;
    final preserveNavigationFocus =
        focusContext?.findAncestorWidgetOfExactType<NavigationSidebar>() !=
        null;
    ref.read(currentPageLabelProvider.notifier).toPage(pageLabel);
    if (!preserveNavigationFocus || focusNode == null) {
      return;
    }
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (focusNode.context != null && focusNode.canRequestFocus) {
        focusNode.requestFocus();
      }
    });
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final navigationState = ref.watch(navigationStateProvider);
    final navigationItems = navigationState.navigationItems;
    final viewMode = navigationState.viewMode;
    final currentIndex = navigationState.currentIndex;
    final backdropOpacity = ref.watch(windowBlurProvider);
    final page = SurfaceLevel.page.colorOf(context.colorScheme);
    final chrome = context.colorScheme.chromeSurface;
    void onSelected(int index) {
      _handleToPage(ref, navigationItems[index].label);
    }

    final hasSidebar = viewMode != ViewMode.mobile;
    final isLtr = Directionality.of(context) == TextDirection.ltr;
    return Container(
      color: backdropOpacity != null ? Colors.transparent : page,
      child: Row(
        children: [
          AnimatedVisibility.sidebar(
            visible: hasSidebar,
            child: Surface(
              color: backdropOpacity != null
                  ? chrome.withValues(alpha: backdropOpacity)
                  : chrome,
              shape: BorderDirectional(end: Divider.createBorderSide(context)),
              child: _SidePaddingRemoved(
                left: !isLtr,
                right: isLtr,
                child: _Sidebar(
                  items: navigationItems,
                  currentIndex: currentIndex,
                  viewMode: viewMode,
                  onSelected: onSelected,
                ),
              ),
            ),
          ),
          Expanded(
            flex: 1,
            child: ClipRect(
              child: LayoutBuilder(
                builder: (_, constraints) {
                  _updateSideBarWidth(ref, constraints.maxWidth);
                  return _SidePaddingRemoved(
                    left: hasSidebar && isLtr,
                    right: hasSidebar && !isLtr,
                    child: child,
                  );
                },
              ),
            ),
          ),
        ],
      ),
    );
  }
}
